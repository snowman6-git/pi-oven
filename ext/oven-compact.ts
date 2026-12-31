/**
 * pi-oven: compaction strategy and summary model (Settings → Auto → Compaction).
 *
 * Reads `auto-compact.json` at every compaction so open sessions follow changes at once:
 * - `mode: "default"` (the default): when `model` is chosen, summarizes with that model using serialized text via
 *   `streamSimple`; when no model is chosen, leaves compaction to pi's built-in flow.
 * - `mode: "last_page"`: snapshots the exact live HTTP wire payload in `before_provider_request` (bit-for-bit exact
 *   `system`/`instructions`/`systemInstruction`, `tools`, `messages`/`input`/`contents`, `reasoning_effort`,
 *   `thinking`, `chat_template_kwargs`, `cache_control`, etc. from token 0) and records only the messages finished
 *   after that request. On compaction, serializes ONLY the delta messages (`[sentinel, ...tailLlm, summaryPrompt]`)
 *   via `ctx.modelRegistry.streamSimple` and merges them onto the untouched cloned live wire payload inside
 *   `onPayload`, preserving token 0..N verbatim so SGLang/vLLM/ink80 and Anthropic/OpenAI prompt caches hit at ~99%.
 *   Falls back safely to default compaction with a visible `[LastPage]` warning if no matching live payload exists,
 *   a different summary model is configured, the provider did not invoke `onPayload`, the context window lacks room,
 *   or the call fails / returns no text.
 */
import type { ExtensionAPI, ExtensionContext, SessionBeforeCompactEvent } from "@earendil-works/pi-coding-agent";
import { convertToLlm, serializeConversation } from "@earendil-works/pi-coding-agent";
import { uuidv7 } from "@earendil-works/pi-ai";
import { readFileSync } from "node:fs";

const FILE_VAR = "PI_OVEN_AUTO_COMPACT_FILE";
const MIN_SUMMARY_ROOM = 2048;
const SENTINEL_PREFIX = "__PI_OVEN_LASTPAGE_SENTINEL__";

type CompactMode = "default" | "last_page";
type CompactConfig = { mode: CompactMode; model: string | null };
type WireField = "messages" | "input" | "contents";

type WireSnapshot = {
	sessionId: string;
	modelId: string;
	thinkingLevel: string;
	field: WireField;
	/** Exact cloned provider wire JSON sent on the last live turn (includes system, tools, messages, template kwargs). */
	payload: Record<string, unknown>;
};

/**
 * Deep-clone a provider wire payload while skipping non-cloneable runtime handles such as `AbortSignal`
 * (attached at `config.abortSignal` by `@google/genai` for `google-generative-ai` / `google-vertex`).
 */
function cloneWireValue<T>(v: T): T {
	if (v === null || typeof v !== "object") return v;
	if (Array.isArray(v)) return v.map((item) => cloneWireValue(item)) as unknown as T;
	if (ArrayBuffer.isView(v)) return structuredClone(v);
	const out: Record<string, unknown> = {};
	for (const [k, val] of Object.entries(v as Record<string, unknown>)) {
		if (val === undefined || typeof val === "function") continue;
		if (k === "abortSignal" || (typeof AbortSignal !== "undefined" && val instanceof AbortSignal)) continue;
		out[k] = cloneWireValue(val);
	}
	return out as T;
}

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

function detectWireField(payload: unknown): WireField | null {
	if (!payload || typeof payload !== "object" || Array.isArray(payload)) return null;
	const p = payload as Record<string, unknown>;
	if (Array.isArray(p.messages)) return "messages";
	if (Array.isArray(p.input)) return "input";
	if (Array.isArray(p.contents)) return "contents";
	return null;
}

function toolCallIdsOf(msg: unknown): string[] {
	if (!msg || typeof msg !== "object") return [];
	const m = msg as { role?: string; content?: unknown };
	if (m.role !== "assistant" || !Array.isArray(m.content)) return [];
	return m.content
		.filter((c: any) => c?.type === "toolCall" && typeof c.id === "string")
		.map((c: any) => c.id as string);
}

/**
 * Strip any trailing assistant toolCall (and partial toolResults) whose tool calls were not all resolved,
 * so providers never reject a dangling tool_use / tool_call block.
 */
function stripTrailingDanglingToolCalls(messages: ReturnType<typeof convertToLlm>): void {
	const seenResults = new Set<string>();
	let i = messages.length - 1;
	while (i >= 0) {
		const m = messages[i] as any;
		if (m?.role === "toolResult") {
			if (typeof m.toolCallId === "string") seenResults.add(m.toolCallId);
			i--;
			continue;
		}
		if (m?.role === "assistant") {
			const ids = toolCallIdsOf(m);
			if (ids.length > 0 && ids.some((id) => !seenResults.has(id))) {
				messages.splice(i);
			}
		}
		break;
	}
}

/** Strip `cache_control` from newly appended delta wire items so we never exceed Anthropic's 4-breakpoint limit. */
function stripCacheControl(v: unknown): void {
	if (!v || typeof v !== "object") return;
	if (Array.isArray(v)) {
		for (const item of v) stripCacheControl(item);
		return;
	}
	const o = v as Record<string, unknown>;
	if ("cache_control" in o) delete o.cache_control;
	for (const val of Object.values(o)) stripCacheControl(val);
}

/** True when a wire-level item is a plain user text turn (not a tool_result / function_call_output container). */
function isPlainWireUser(item: unknown, field: WireField): boolean {
	if (!item || typeof item !== "object" || Array.isArray(item)) return false;
	const m = item as Record<string, unknown>;
	if (field === "contents") {
		if (m.role !== "user" || !Array.isArray(m.parts)) return false;
		return !m.parts.some((p: any) => p && typeof p === "object" && "functionResponse" in p);
	}
	if (field === "input") {
		return m.role === "user" && (m.type == null || m.type === "message");
	}
	if (m.role !== "user") return false;
	if (Array.isArray(m.content)) {
		return !m.content.some((b: any) => b && typeof b === "object" && b.type === "tool_result");
	}
	return typeof m.content === "string";
}

/** Merge a trailing plain user wire message with a newly appended plain user wire message (same API format). */
function mergeWireUser(base: Record<string, unknown>, extra: Record<string, unknown>, field: WireField): boolean {
	if (field === "contents") {
		if (!Array.isArray(base.parts) || !Array.isArray(extra.parts)) return false;
		base.parts.push({ text: "\n\n---\n\n" }, ...extra.parts);
		return true;
	}
	const bc = base.content;
	const ec = extra.content;
	if (typeof bc === "string" && typeof ec === "string") {
		base.content = `${bc}\n\n---\n\n${ec}`;
		return true;
	}
	if (Array.isArray(bc) && Array.isArray(ec)) {
		const sepType = field === "input" ? "input_text" : "text";
		bc.push({ type: sepType, text: "\n\n---\n\n" }, ...ec);
		return true;
	}
	if (typeof bc === "string" && Array.isArray(ec)) {
		const textType = field === "input" ? "input_text" : "text";
		base.content = [{ type: textType, text: bc }, { type: textType, text: "\n\n---\n\n" }, ...ec];
		return true;
	}
	if (Array.isArray(bc) && typeof ec === "string") {
		const textType = field === "input" ? "input_text" : "text";
		bc.push({ type: textType, text: `\n\n---\n\n${ec}` });
		return true;
	}
	return false;
}

/**
 * Clamp decode token limit downward ONLY when `tokensBefore + max_tokens` would exceed `contextWindow`,
 * without touching the tokenized prompt prefix or violating Anthropic's `max_tokens > thinking.budget_tokens` rule.
 */
function clampMaxTokensIfNeeded(payload: Record<string, unknown>, tokensBefore: number, contextWindow: number): void {
	if (!(contextWindow > 0 && tokensBefore > 0)) return;
	const available = Math.floor(contextWindow - tokensBefore - 512);
	if (available < MIN_SUMMARY_ROOM) return;
	const thinkingBudget =
		payload.thinking && typeof payload.thinking === "object" && typeof (payload.thinking as any).budget_tokens === "number"
			? ((payload.thinking as any).budget_tokens as number)
			: 0;
	const floor = Math.max(MIN_SUMMARY_ROOM, thinkingBudget > 0 ? thinkingBudget + 1024 : 0);
	const clampVal = (cur: unknown): number | undefined => {
		if (typeof cur !== "number" || !Number.isFinite(cur)) return undefined;
		if (tokensBefore + cur <= contextWindow) return undefined;
		const next = Math.max(floor, available);
		return next < cur ? next : undefined;
	};
	for (const key of ["max_tokens", "max_completion_tokens", "max_output_tokens"]) {
		const next = clampVal(payload[key]);
		if (next !== undefined) payload[key] = next;
	}
	if (payload.generationConfig && typeof payload.generationConfig === "object") {
		const gc = payload.generationConfig as Record<string, unknown>;
		const next = clampVal(gc.maxOutputTokens);
		if (next !== undefined) gc.maxOutputTokens = next;
	}
	if (payload.config && typeof payload.config === "object") {
		const cfg = payload.config as Record<string, unknown>;
		const next = clampVal(cfg.maxOutputTokens);
		if (next !== undefined) cfg.maxOutputTokens = next;
	}
}

/** Never force a specific tool call during compaction, preserving each provider's native `tool_choice` / `toolConfig` schema. */
function relaxForcedToolChoice(payload: Record<string, unknown>, api: string): void {
	const tc = payload.tool_choice;
	if (tc != null) {
		if (api === "anthropic-messages") {
			if (typeof tc === "object" && !Array.isArray(tc)) {
				const kind = (tc as Record<string, unknown>).type;
				if (kind !== "auto" && kind !== "none") payload.tool_choice = { type: "auto" };
			} else if (typeof tc === "string" && tc !== "auto" && tc !== "none") {
				payload.tool_choice = { type: "auto" };
			}
		} else if (tc !== "auto" && tc !== "none") {
			payload.tool_choice = "auto";
		}
	}
	const cfg = payload.config;
	if (cfg && typeof cfg === "object") {
		const tcObj = (cfg as Record<string, unknown>).toolConfig;
		if (tcObj && typeof tcObj === "object") {
			const fcc = (tcObj as Record<string, unknown>).functionCallingConfig;
			if (fcc && typeof fcc === "object") {
				const fccRec = fcc as Record<string, unknown>;
				if (fccRec.mode != null && fccRec.mode !== "AUTO" && fccRec.mode !== "NONE") {
					fccRec.mode = "AUTO";
					delete fccRec.allowedFunctionNames;
				}
			}
		}
	}
}

function appendLlmUserText(msg: any, extra: string): any {
	const copy = structuredClone(msg);
	if (typeof copy.content === "string") {
		copy.content = `${copy.content}\n\n---\n\n${extra}`;
	} else if (Array.isArray(copy.content)) {
		copy.content.push({ type: "text", text: `\n\n---\n\n${extra}` });
	} else {
		copy.content = [{ type: "text", text: extra }];
	}
	return copy;
}

/** Mutate `target` in place so its keys match `source` identically, returning `target` as well. */
function replaceObjectInPlace(target: Record<string, unknown>, source: Record<string, unknown>): Record<string, unknown> {
	for (const k of Object.keys(target)) {
		if (!(k in source)) delete target[k];
	}
	for (const [k, v] of Object.entries(source)) {
		target[k] = v;
	}
	return target;
}

async function runSerializedCompact(
	want: string,
	thinkingLevel: string,
	event: SessionBeforeCompactEvent,
	ctx: ExtensionContext,
	fallbackReason?: string,
) {
	const { preparation, signal, customInstructions } = event;
	const back = (why: string) => {
		if (!signal.aborted) ctx.ui.notify(`[Compaction] ${want}: ${why}; using the default compaction`, "warning");
		return undefined;
	};
	const at = want.indexOf("/");
	const model = ctx.modelRegistry.find(want.slice(0, at), want.slice(at + 1));
	if (!model) return back("not found");

	try {
		const { messagesToSummarize, turnPrefixMessages, previousSummary, firstKeptEntryId, tokensBefore, fileOps } = preparation;
		if (model.contextWindow > 0 && tokensBefore + MIN_SUMMARY_ROOM > model.contextWindow) {
			return back("its context window is too small");
		}

		const text = serializeConversation(convertToLlm([...messagesToSummarize, ...turnPrefixMessages]));
		const previous = previousSummary ? `Previous summary:\n${previousSummary}\n\n` : "";
		const focus = customInstructions?.trim() ? `\n\nAdditional focus: ${customInstructions.trim()}` : "";
		const prompt = `${INSTRUCTIONS}${focus}\n\n${previous}<conversation>\n${text}\n</conversation>`;

		const options: Record<string, unknown> = {
			signal,
			cacheRetention: "none",
			sessionId: uuidv7(),
		};
		if (model.reasoning && thinkingLevel && thinkingLevel !== "off") {
			options.reasoning = thinkingLevel;
		}
		const response = await ctx.modelRegistry
			.streamSimple(
				model,
				{ messages: [{ role: "user" as const, content: [{ type: "text" as const, text: prompt }], timestamp: Date.now() }] },
				options as any,
			)
			.result();
		if (signal.aborted || response.stopReason === "aborted") return;
		if (response.stopReason === "error") return back(response.errorMessage || "the call failed");
		if (response.stopReason === "length") return back("the summary was cut off");
		const body = extractText(response.content);
		if (!body.trim()) return back("empty summary");
		const { readFiles, modifiedFiles } = fileLists(fileOps);
		const summary = body + fileSections(readFiles, modifiedFiles);
		return {
			compaction: {
				summary,
				firstKeptEntryId,
				tokensBefore,
				usage: response.usage,
				details: { readFiles, modifiedFiles, mode: "default", ...(fallbackReason ? { fallbackReason } : {}) },
			},
		};
	} catch (error) {
		return back(error instanceof Error ? error.message : String(error));
	}
}

async function runLastPageCompact(
	snapshot: WireSnapshot | null,
	tail: unknown[],
	event: SessionBeforeCompactEvent,
	ctx: ExtensionContext,
) {
	const { preparation, signal, customInstructions } = event;
	const back = (why: string) => {
		if (!signal.aborted) ctx.ui.notify(`[LastPage] ${why}; using the default compaction`, "warning");
		return undefined;
	};
	const model = ctx.model;
	if (!model) return back("no active model");
	if (event.reason === "overflow") {
		return back("context overflow requires default compaction");
	}

	const sessionId = ctx.sessionManager.getSessionId();
	const modelId = `${model.provider}/${model.id}`;
	if (!snapshot || snapshot.sessionId !== sessionId || snapshot.modelId !== modelId) {
		return back("no matching live wire payload snapshot yet");
	}
	const baseList = snapshot.payload[snapshot.field];
	if (!Array.isArray(baseList) || baseList.length === 0) {
		return back("live wire payload has no messages");
	}

	const { firstKeptEntryId, tokensBefore, fileOps } = preparation;
	if (model.contextWindow > 0 && tokensBefore + MIN_SUMMARY_ROOM > model.contextWindow) {
		return back("context window too small for prefix + summary");
	}

	try {
		const tailLlm = convertToLlm(tail as any);
		stripTrailingDanglingToolCalls(tailLlm);

		const focus = customInstructions?.trim() ? `\n\nAdditional focus: ${customInstructions.trim()}` : "";
		const prompt = `${LAST_PAGE_INSTRUCTIONS}${focus}`;

		// Append the LastPage prompt to `tailLlm` without creating adjacent user messages inside `deltaLlm`.
		const now = Date.now();
		const deltaLlm = [...tailLlm];
		if (deltaLlm.length > 0 && (deltaLlm[deltaLlm.length - 1] as any)?.role === "user") {
			deltaLlm[deltaLlm.length - 1] = appendLlmUserText(deltaLlm[deltaLlm.length - 1], prompt);
		} else {
			deltaLlm.push({ role: "user" as const, content: [{ type: "text" as const, text: prompt }], timestamp: now });
		}

		// When `deltaLlm` starts with a non-user message (e.g. assistant reply + tool results from the last turn),
		// prepend a unique sentinel user message so every provider's serializer accepts the leading assistant turn
		// without merging sentinel into a subsequent user turn.
		const needsSentinel = (deltaLlm[0] as any)?.role !== "user";
		const sentinel = needsSentinel ? `${SENTINEL_PREFIX}:${uuidv7()}` : null;
		const sendMessages = sentinel
			? [{ role: "user" as const, content: [{ type: "text" as const, text: sentinel }], timestamp: now - 2 }, ...deltaLlm]
			: deltaLlm;

		let payloadMerged = false;

		const cacheRetention = sessionCacheRetention();
		const options: Record<string, unknown> = {
			signal,
			sessionId,
			...(cacheRetention ? { cacheRetention } : {}),
			onPayload: (compactPayload: unknown) => {
				if (!compactPayload || typeof compactPayload !== "object" || Array.isArray(compactPayload)) {
					throw new Error("unexpected provider payload shape");
				}
				const cp = compactPayload as Record<string, unknown>;
				const deltaArr = cp[snapshot.field];
				if (!Array.isArray(deltaArr)) {
					throw new Error(`provider payload missing "${snapshot.field}" array`);
				}
				let startIdx = 0;
				if (sentinel) {
					const sIdx = deltaArr.findIndex((item) => {
						try {
							return JSON.stringify(item).includes(sentinel);
						} catch {
							return false;
						}
					});
					if (sIdx < 0) throw new Error("could not locate delta boundary in serialized payload");
					startIdx = sIdx + 1;
				} else if (snapshot.field === "messages" || snapshot.field === "input") {
					// Skip any synthetic leading system/developer message if the provider injected one.
					while (startIdx < deltaArr.length && ((deltaArr[startIdx] as any)?.role === "system" || (deltaArr[startIdx] as any)?.role === "developer")) {
						startIdx++;
					}
				}
				const deltaWire = cloneWireValue(deltaArr.slice(startIdx));
				if (deltaWire.length === 0) throw new Error("empty serialized delta");
				stripCacheControl(deltaWire);

				// Clone the live wire payload untouched from token 0 (system + tools + messages + template kwargs).
				const merged = cloneWireValue(snapshot.payload);
				const list = merged[snapshot.field] as unknown[];

				// Avoid two consecutive plain user turns (rejected by Anthropic & strict Jinja chat templates)
				// when `tailLlm` was empty after a failed/aborted request whose prompt was already at the end.
				if (
					list.length > 0 &&
					isPlainWireUser(list[list.length - 1], snapshot.field) &&
					isPlainWireUser(deltaWire[0], snapshot.field)
				) {
					if (mergeWireUser(list[list.length - 1] as Record<string, unknown>, deltaWire[0] as Record<string, unknown>, snapshot.field)) {
						deltaWire.shift();
					}
				}
				list.push(...deltaWire);

				// Preserve stream flag and live AbortSignal (Google SDK) from compactPayload; never force a tool call.
				if ("stream" in cp) merged.stream = cp.stream;
				if (
					cp.config &&
					typeof cp.config === "object" &&
					"abortSignal" in (cp.config as Record<string, unknown>) &&
					merged.config &&
					typeof merged.config === "object"
				) {
					(merged.config as Record<string, unknown>).abortSignal = (cp.config as Record<string, unknown>).abortSignal;
				}
				relaxForcedToolChoice(merged, model.api);
				clampMaxTokensIfNeeded(merged, tokensBefore, model.contextWindow);

				payloadMerged = true;
				return replaceObjectInPlace(cp, merged);
			},
		};

		if (model.reasoning && snapshot.thinkingLevel && snapshot.thinkingLevel !== "off") {
			options.reasoning = snapshot.thinkingLevel;
		}

		const response = await ctx.modelRegistry.streamSimple(model, { messages: sendMessages }, options as any).result();
		if (signal.aborted || response.stopReason === "aborted") return;
		if (!payloadMerged) return back("provider did not invoke onPayload");
		if (response.stopReason === "error") return back(response.errorMessage || "the call failed");
		if (response.stopReason === "length") return back("the summary was cut off");
		const body = extractText(response.content);
		if (!body.trim()) {
			return back(response.stopReason === "toolUse" ? "model returned tool calls instead of a summary" : "empty summary");
		}
		const { readFiles, modifiedFiles } = fileLists(fileOps);
		const summary = body + fileSections(readFiles, modifiedFiles);
		return {
			compaction: {
				summary,
				firstKeptEntryId,
				tokensBefore,
				usage: response.usage,
				details: { readFiles, modifiedFiles, mode: "last_page" },
			},
		};
	} catch (error) {
		return back(error instanceof Error ? error.message : String(error));
	}
}

export default function (pi: ExtensionAPI) {
	let lastSnapshot: WireSnapshot | null = null;
	let tailMessages: unknown[] = [];
	let compacting = false;

	const resetSnapshot = () => {
		lastSnapshot = null;
		tailMessages = [];
	};

	pi.on("session_start", resetSnapshot);
	pi.on("session_tree", resetSnapshot);
	pi.on("session_compact", resetSnapshot);
	pi.on("session_shutdown", resetSnapshot);

	// Capture the EXACT provider wire JSON payload (system/instructions + tools + messages/input/contents +
	// reasoning/thinking/chat_template_kwargs) right before each live LLM request so LastPage compaction matches
	// the KV prefix bit-for-bit from token 0.
	pi.on("before_provider_request", (event, ctx) => {
		if (compacting || !ctx.model) return undefined;
		const field = detectWireField(event.payload);
		if (!field) return undefined;
		try {
			lastSnapshot = {
				sessionId: ctx.sessionManager.getSessionId(),
				modelId: `${ctx.model.provider}/${ctx.model.id}`,
				thinkingLevel: pi.getThinkingLevel(),
				field,
				payload: cloneWireValue(event.payload as Record<string, unknown>),
			};
			tailMessages = [];
		} catch {
			resetSnapshot();
		}
		return undefined;
	});

	// Record all LLM-visible messages completed AFTER `lastSnapshot` was dispatched, excluding error/aborted replies
	// and pi-oven internal note custom messages.
	pi.on("message_end", (event) => {
		if (compacting || !lastSnapshot) return;
		const m = event.message as any;
		if (!m || typeof m !== "object") return;
		if (m.role === "assistant" && (m.stopReason === "error" || m.stopReason === "aborted")) return;
		if (m.role === "custom" && (m.customType === "oven-baton" || m.customType === "oven-rest")) return;
		if (
			m.role === "assistant" ||
			m.role === "toolResult" ||
			m.role === "user" ||
			m.role === "bashExecution" ||
			m.role === "custom"
		) {
			try {
				tailMessages.push(structuredClone(m));
			} catch {
				// ignore non-cloneable custom payloads
			}
		}
	});

	pi.on("session_before_compact", async (event, ctx) => {
		const { mode, model: want } = readConfig();
		const level = pi.getThinkingLevel();
		if (mode === "last_page") {
			const currentId = ctx.model ? `${ctx.model.provider}/${ctx.model.id}` : null;
			if (want && want !== currentId) {
				const reason = `separate summary model (${want}) cannot share KV cache`;
				if (!event.signal.aborted) {
					ctx.ui.notify(`[LastPage] ${reason}; using the default compaction`, "warning");
				}
				return runSerializedCompact(want, level, event, ctx, reason);
			}
			compacting = true;
			try {
				const res = await runLastPageCompact(lastSnapshot, tailMessages, event, ctx);
				if (res) return res;
				// LastPage fell back: if the user also configured a summary model equal to current, pi's default handles it.
				return undefined;
			} finally {
				compacting = false;
			}
		}
		if (!want) return;
		return runSerializedCompact(want, level, event, ctx);
	});
}
