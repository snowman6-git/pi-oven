/**
 * pi-oven: compaction strategy and summary model (Settings → Auto → Compaction).
 *
 * Reads `auto-compact.json` at every compaction so open sessions follow changes at once:
 * - `mode: "default"` (the default): when `model` is chosen, summarizes with that model using serialized text; when no
 *   model is chosen, leaves compaction to pi's built-in flow.
 * - `mode: "last_page"`: keeps the live session's exact `systemPrompt`, `tools`, and `messages` prefix intact and
 *   appends a single user prompt asking for a plain-text summary (no tool calls), preserving `sessionId` and cache
 *   retention so local KV-prefix caches and prompt caching hit ~99.9%. Falls back safely to default compaction if a
 *   different summary model is configured, the context window cannot fit the reply, or the call fails / returns no text.
 */
import type { ExtensionAPI, ExtensionContext, SessionBeforeCompactEvent } from "@earendil-works/pi-coding-agent";
import { buildSessionContext, convertToLlm, serializeConversation } from "@earendil-works/pi-coding-agent";
import { uuidv7 } from "@earendil-works/pi-ai";
import { readFileSync } from "node:fs";

const FILE_VAR = "PI_OVEN_AUTO_COMPACT_FILE";
const MAX_OUTPUT = 8192;

type CompactMode = "default" | "last_page";
type CompactConfig = { mode: CompactMode; model: string | null };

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

async function runLastPageCompact(pi: ExtensionAPI, event: SessionBeforeCompactEvent, ctx: ExtensionContext) {
	const { preparation, branchEntries, signal, customInstructions } = event;
	const back = (why: string) => {
		if (!signal.aborted) ctx.ui.notify(`LastPage compaction: ${why}; using the default compaction`, "warning");
		return undefined;
	};
	const model = ctx.model;
	if (!model) return back("no active model");

	const maxTokens = Math.min(MAX_OUTPUT, model.maxTokens && model.maxTokens > 0 ? model.maxTokens : MAX_OUTPUT);
	const { firstKeptEntryId, tokensBefore, fileOps } = preparation;
	if (tokensBefore + maxTokens + 2048 > model.contextWindow) {
		return back("context window too small for prefix + summary");
	}

	try {
		const systemPrompt = ctx.getSystemPrompt();
		const allByName = new Map(pi.getAllTools().map((t) => [t.name, t]));
		const tools = pi
			.getActiveTools()
			.map((name) => allByName.get(name))
			.filter((t): t is NonNullable<typeof t> => !!t)
			.map((t) => ({ name: t.name, description: t.description, parameters: t.parameters }));

		const history = convertToLlm(buildSessionContext(branchEntries).messages);
		if (!history.length) return back("no conversation messages");

		const focus = customInstructions?.trim() ? `\n\nAdditional focus: ${customInstructions.trim()}` : "";
		const prompt = `${LAST_PAGE_INSTRUCTIONS}${focus}`;
		const messages = [
			...history,
			{ role: "user" as const, content: [{ type: "text" as const, text: prompt }], timestamp: Date.now() },
		];

		const cacheRetention = sessionCacheRetention();
		const response = await ctx.modelRegistry.complete(
			model,
			{ systemPrompt, tools, messages },
			{
				maxTokens,
				signal,
				sessionId: ctx.sessionManager.getSessionId(),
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
			return runLastPageCompact(pi, event, ctx);
		}
		if (!want) return;
		return runSerializedCompact(want, event, ctx);
	});
}
