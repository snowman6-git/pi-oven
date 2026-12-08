/**
 * pi-oven: compaction strategy and summary model (Settings → Auto → Compaction).
 *
 * Reads `auto-compact.json` at every compaction so open sessions follow changes at once:
 * - `mode: "default"` (the default): when `model` is chosen, summarizes with that model using serialized text; when no
 *   model is chosen, leaves compaction to pi's built-in flow.
 * - `mode: "last_page"`: snapshots the exact post-transform transcript (`context_with_system`, which already holds the
 *   leading `role: "system"` prompt + tool declarations and all `context` hook transforms) from the last live turn,
 *   appends only the new messages finished after that snapshot plus a single plain-text summary `user` prompt, and
 *   calls `complete(model, { messages }, ...)` WITHOUT re-passing `systemPrompt`/`tools` (which would duplicate the
 *   leading system message and break the KV prefix at token 0). Falls back safely to default compaction if no matching
 *   snapshot exists, a different summary model is configured, the context window cannot fit the reply, or the call
 *   fails / returns no text.
 */
import type { ExtensionAPI, ExtensionContext, SessionBeforeCompactEvent } from "@earendil-works/pi-coding-agent";
import { convertToLlm, serializeConversation } from "@earendil-works/pi-coding-agent";
import { uuidv7 } from "@earendil-works/pi-ai";
import { readFileSync } from "node:fs";

const FILE_VAR = "PI_OVEN_AUTO_COMPACT_FILE";
const MAX_OUTPUT = 8192;

type CompactMode = "default" | "last_page";
type CompactConfig = { mode: CompactMode; model: string | null };

type TurnSnapshot = {
	sessionId: string;
	modelId: string;
	/** Exact LLM-ready messages sent on the last live turn (includes leading system message + tools). */
	messages: ReturnType<typeof convertToLlm>;
};

/** Read compaction mode and optional summary model ("provider/modelId") from auto-compact.json. */
function readConfig(): CompactConfig {
	const file = process.env[FILE_VAR];
	if (!file) return { mode: "default", model: null };
	try {
		const raw = JSON.parse(readFileSync(file, "utf8"));
		const mode: CompactMode = raw?.mode === "last_page" ? "last_page" : "default";
		let model: string | null = null;
		if (typeof raw?.model === "string") {
			const at = raw.model.indexOf("/");
			if (at > 0 && at < raw.model.length - 1) model = raw.model;
		}
		return { mode, model };
	} catch {
		return { mode: "default", model: null };
	}
}

function sessionCacheRetention(): "long" | "short" | "none" | undefined {
	const v = process.env.PI_CACHE_RETENTION;
	return v === "long" || v === "short" || v === "none" ? v : undefined;
}

const INSTRUCTIONS = `Summarize the conversation below so work can continue from the summary alone. Use these sections:
## Goal
## Decisions (and why)
## Files (full paths, what was changed or is still relevant)
## Current state
## Remaining work and next step
Keep the user's standing instructions and preferences. Drop tool output and dead ends. Be concise.`;

const LAST_PAGE_INSTRUCTIONS = `Context compaction requested. Do NOT call any tools — output ONLY a plain-text summary of the conversation above so work can continue from the summary alone. Use these exact sections:
## Goal
## Decisions (and why)
## Files (full paths, what was changed or is still relevant)
## Current state
## Remaining work and next step
Keep the user's standing instructions and preferences. Drop tool output and dead ends. Be concise.`;

/** The files read and changed, as pi appends them to a summary (its own helpers are not exported). */
function fileLists(ops: { read: Set<string>; written: Set<string>; edited: Set<string> }) {
	const modified = new Set([...ops.edited, ...ops.written]);
	return { readFiles: [...ops.read].filter((f) => !modified.has(f)).sort(), modifiedFiles: [...modified].sort() };
}

function fileSections(readFiles: string[], modifiedFiles: string[]): string {
	const sections: string[] = [];
	if (readFiles.length) sections.push(`<read-files>\n${readFiles.join("\n")}\n</read-files>`);
	if (modifiedFiles.length) sections.push(`<modified-files>\n${modifiedFiles.join("\n")}\n</modified-files>`);
	return sections.length ? `\n\n${sections.join("\n\n")}` : "";
}

function extractText(content: readonly { type: string; text?: string }[]): string {
	return content
		.filter((c): c is { type: "text"; text: string } => c.type === "text" && typeof c.text === "string")
		.map((c) => c.text)
		.join("\n");
}

function hasUnresolvedToolCall(msg: unknown): boolean {
	if (!msg || typeof msg !== "object") return false;
	const m = msg as { role?: string; content?: unknown };
	return m.role === "assistant" && Array.isArray(m.content) && m.content.some((c: any) => c?.type === "toolCall");
}

async function runSerializedCompact(want: string, event: SessionBeforeCompactEvent, ctx: ExtensionContext) {
	const { preparation, signal, customInstructions } = event;
	const back = (why: string) => {
		if (!signal.aborted) ctx.ui.notify(`Compaction model ${want}: ${why}; using the default compaction`, "warning");
		return undefined;
	};
	const at = want.indexOf("/");
	const model = ctx.modelRegistry.find(want.slice(0, at), want.slice(at + 1));
	if (!model) return back("not found");

	const maxTokens = Math.min(MAX_OUTPUT, model.maxTokens && model.maxTokens > 0 ? model.maxTokens : MAX_OUTPUT);

	try {
		const { messagesToSummarize, turnPrefixMessages, previousSummary, firstKeptEntryId, tokensBefore, fileOps } = preparation;
		// the context being summarized must fit with room for instructions + the answer
		if (tokensBefore + maxTokens + 2048 > model.contextWindow) return back("its context window is too small");

		const text = serializeConversation(convertToLlm([...messagesToSummarize, ...turnPrefixMessages]));
		const previous = previousSummary ? `Previous summary:\n${previousSummary}\n\n` : "";
		const focus = customInstructions?.trim() ? `\n\nAdditional focus: ${customInstructions.trim()}` : "";
		const prompt = `${INSTRUCTIONS}${focus}\n\n${previous}<conversation>\n${text}\n</conversation>`;

		const response = await ctx.modelRegistry.complete(
			model,
			{ messages: [{ role: "user" as const, content: [{ type: "text" as const, text: prompt }], timestamp: Date.now() }] },
			{ maxTokens, signal, cacheRetention: "none", sessionId: uuidv7() },
		);
		if (signal.aborted || response.stopReason === "aborted") return;
		// pi's own rule: an error or a cut-off answer is never kept as a checkpoint
		if (response.stopReason === "error") return back(response.errorMessage || "the call failed");
		if (response.stopReason === "length") return back("the summary was cut off");
		const body = extractText(response.content);
		if (!body.trim()) return back("empty summary");
		const { readFiles, modifiedFiles } = fileLists(fileOps);
		const summary = body + fileSections(readFiles, modifiedFiles);
		return { compaction: { summary, firstKeptEntryId, tokensBefore, usage: response.usage, details: { readFiles, modifiedFiles } } };
	} catch (error) {
		return back(error instanceof Error ? error.message : String(error));
	}
}

async function runLastPageCompact(
	snapshot: TurnSnapshot | null,
	tail: unknown[],
	event: SessionBeforeCompactEvent,
	ctx: ExtensionContext,
) {
	const { preparation, signal, customInstructions } = event;
	const back = (why: string) => {
		if (!signal.aborted) ctx.ui.notify(`LastPage compaction: ${why}; using the default compaction`, "warning");
		return undefined;
	};
	const model = ctx.model;
	if (!model) return back("no active model");

	const sessionId = ctx.sessionManager.getSessionId();
	const modelId = `${model.provider}/${model.id}`;
	if (!snapshot || snapshot.sessionId !== sessionId || snapshot.modelId !== modelId || !snapshot.messages.length) {
		return back("no matching live prefix snapshot yet");
	}

	const maxTokens = Math.min(MAX_OUTPUT, model.maxTokens && model.maxTokens > 0 ? model.maxTokens : MAX_OUTPUT);
	const { firstKeptEntryId, tokensBefore, fileOps } = preparation;
	if (tokensBefore + maxTokens + 2048 > model.contextWindow) {
		return back("context window too small for prefix + summary");
	}

	try {
		const tailLlm = convertToLlm(tail as any);
		// If the last message in the tail is an assistant toolCall with no toolResult yet (e.g. aborted mid-tool),
		// drop it so providers don't reject a dangling tool call.
		if (tailLlm.length && hasUnresolvedToolCall(tailLlm[tailLlm.length - 1])) {
			tailLlm.pop();
		}

		const focus = customInstructions?.trim() ? `\n\nAdditional focus: ${customInstructions.trim()}` : "";
		const prompt = `${LAST_PAGE_INSTRUCTIONS}${focus}`;
		// Pass ONLY `{ messages }`: snapshot.messages[0] is already the live leading `role: "system"` message
		// carrying the exact system prompt and tool declarations, so normalizeContext() leaves the prefix untouched.
		const messages = [
			...snapshot.messages,
			...tailLlm,
			{ role: "user" as const, content: [{ type: "text" as const, text: prompt }], timestamp: Date.now() },
		];

		const cacheRetention = sessionCacheRetention();
		const response = await ctx.modelRegistry.complete(
			model,
			{ messages },
			{
				maxTokens,
				signal,
				sessionId,
				...(cacheRetention ? { cacheRetention } : {}),
			},
		);
		if (signal.aborted || response.stopReason === "aborted") return;
		if (response.stopReason === "error") return back(response.errorMessage || "the call failed");
		if (response.stopReason === "length") return back("the summary was cut off");
		const body = extractText(response.content);
		if (!body.trim()) {
			return back(response.stopReason === "toolUse" ? "model returned tool calls instead of a summary" : "empty summary");
		}
		const { readFiles, modifiedFiles } = fileLists(fileOps);
		const summary = body + fileSections(readFiles, modifiedFiles);
		return { compaction: { summary, firstKeptEntryId, tokensBefore, usage: response.usage, details: { readFiles, modifiedFiles } } };
	} catch (error) {
		return back(error instanceof Error ? error.message : String(error));
	}
}

export default function (pi: ExtensionAPI) {
	let lastSnapshot: TurnSnapshot | null = null;
	let tailMessages: unknown[] = [];

	const resetSnapshot = () => {
		lastSnapshot = null;
		tailMessages = [];
	};

	pi.on("session_start", resetSnapshot);
	pi.on("session_tree", resetSnapshot);
	pi.on("session_compact", resetSnapshot);

	// Capture the exact post-transform transcript (leading system message + tools + filtered messages) right before
	// each live LLM call so LastPage compaction reuses the exact same byte/token prefix from token 0.
	pi.on("context_with_system", (event, ctx) => {
		if (!ctx.model) return undefined;
		try {
			lastSnapshot = {
				sessionId: ctx.sessionManager.getSessionId(),
				modelId: `${ctx.model.provider}/${ctx.model.id}`,
				messages: structuredClone(convertToLlm(event.messages)),
			};
			tailMessages = [];
		} catch {
			resetSnapshot();
		}
		return undefined;
	});

	// Record valid messages completed after the last snapshot (typically the final assistant reply of that turn).
	pi.on("message_end", (event) => {
		if (!lastSnapshot) return;
		const m = event.message as any;
		if (!m || typeof m !== "object") return;
		if (m.role === "assistant" && (m.stopReason === "error" || m.stopReason === "aborted")) return;
		if (m.role === "assistant" || m.role === "toolResult") {
			try {
				tailMessages.push(structuredClone(m));
			} catch {
				// ignore non-cloneable custom payloads
			}
		}
	});

	pi.on("session_before_compact", async (event, ctx) => {
		const { mode, model: want } = readConfig();
		if (mode === "last_page") {
			const currentId = ctx.model ? `${ctx.model.provider}/${ctx.model.id}` : null;
			if (want && want !== currentId) {
				if (!event.signal.aborted) {
					ctx.ui.notify(
						`LastPage compaction: separate model (${want}) cannot share KV cache; falling back to default compaction`,
						"warning",
					);
				}
				return runSerializedCompact(want, event, ctx);
			}
			return runLastPageCompact(lastSnapshot, tailMessages, event, ctx);
		}
		if (!want) return;
		return runSerializedCompact(want, event, ctx);
	});
}
