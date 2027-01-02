/**
 * pi-oven: system-prompt placement for global `~/.pi/agent/AGENTS.md` and `<cwd>` reinforcement
 * (Settings → Instructions).
 *
 * Reads `agents-md.json` (`PI_OVEN_AGENTS_FILE`) at load and refreshes at `session_start` so active
 * sessions keep a stable KV prompt prefix across turns:
 * - `"default"`: leave pi's native `<project_context>` layout untouched.
 * - `"start"`: extract ONLY the global `AGENTS.md` (or `AGENTS.override.md`) entry from
 *   `project_context` (leaving any project-local `AGENTS.md` in place) and move it to the very
 *   beginning of the system prompt.
 * - `"end"`: move ONLY the global `AGENTS.md` (or `AGENTS.override.md`) entry to the very end of
 *   the system prompt (after `<skills>`, `<model>`, `<cwd>`, and extension sections such as
 *   `<ponytail>` or mid-conversation sections like `<autoresearch>`).
 * - `reinforceCwd`: rewrite `<cwd>` with an explicit working-directory directive and move it after
 *   `<skills>` and extension sections (right before `global_agents` when `placement === "end"`).
 */
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";
import { readFileSync, realpathSync } from "node:fs";
import { homedir } from "node:os";
import { join, resolve } from "node:path";

const FILE_VAR = "PI_OVEN_AGENTS_FILE";
const PATH_VAR = "PI_OVEN_AGENTS_PATH";
const SECTION_KEY = "global_agents";

const PROJECT_OPEN = "<project_context>\n";
const PROJECT_CLOSE = "\n</project_context>";
const PROJECT_HEADER = "Project-specific instructions and guidelines:\n\n";
const ENTRY_OPEN_PREFIX = '<project_instructions path="';
const ENTRY_CLOSE = "\n</project_instructions>";
const ENTRY_SEP = `${ENTRY_CLOSE}\n\n${ENTRY_OPEN_PREFIX}`;

const CWD_OPEN = "<cwd>";
const CWD_CLOSE = "</cwd>";
const CWD_REINFORCE_PREFIX = "Current working directory: ";
const CWD_REINFORCE_NOTE =
	"All relative file paths and bash commands run in this exact directory. Do NOT `cd ~` or write files outside this directory unless the user explicitly asks.";
const CWD_BLOCK_RE = /(?<=^|\n)<cwd>\n(?:(?!<cwd>)[\s\S])*?\n<\/cwd>(?=\n|$)/g;

export type Placement = "default" | "start" | "end";

export type AgentsConfig = {
	placement: Placement;
	reinforceCwd: boolean;
};

export type SystemLikeMessage = {
	role?: string;
	content?: unknown;
	sections?: Record<string, string | null>;
	toolsAdded?: unknown[];
	toolsRemoved?: unknown[];
	[key: string]: unknown;
};

const DEFAULT_CONFIG: AgentsConfig = {
	placement: "default",
	reinforceCwd: false,
};

export function readConfig(file = process.env[FILE_VAR]): AgentsConfig {
	if (!file) return { ...DEFAULT_CONFIG };
	try {
		const raw = JSON.parse(readFileSync(file, "utf8")) as {
			placement?: unknown;
			reinforceCwd?: unknown;
		};
		const placement: Placement =
			raw?.placement === "start" || raw?.placement === "end" || raw?.placement === "default"
				? raw.placement
				: "default";
		const reinforceCwd = raw?.reinforceCwd === true;
		return { placement, reinforceCwd };
	} catch {
		// Missing or malformed config falls back to pi's native placement.
		return { ...DEFAULT_CONFIG };
	}
}

export function readPlacement(file = process.env[FILE_VAR]): Placement {
	return readConfig(file).placement;
}

export function defaultGlobalAgentsPath(): string {
	const explicit = process.env[PATH_VAR];
	if (explicit && explicit.trim()) return explicit.trim();
	const agentDir = process.env.PI_CODING_AGENT_DIR?.trim() || join(homedir(), ".pi", "agent");
	return join(agentDir, "AGENTS.md");
}

function tryRealpath(p: string): string | null {
	try {
		return realpathSync(p);
	} catch {
		// File may not exist or be synthetic in tests.
		return null;
	}
}

function normalizePath(p: string): string {
	return resolve(p.replace(/\\/g, "/")).replace(/\\/g, "/");
}

export function makePathMatcher(globalPath: string): (candidate: string) => boolean {
	const rawTargets = [globalPath];
	if (/(?:^|[\\/])AGENTS\.md$/.test(globalPath)) {
		rawTargets.push(`${globalPath.slice(0, -"AGENTS.md".length)}AGENTS.override.md`);
	}
	const normTargets = new Set(rawTargets.map(normalizePath));
	const realTargets = new Set<string>();
	for (const target of rawTargets) {
		const real = tryRealpath(target)?.replace(/\\/g, "/");
		if (real) realTargets.add(real);
	}
	return (candidate: string): boolean => {
		if (!candidate) return false;
		if (normTargets.has(normalizePath(candidate))) return true;
		const realCand = tryRealpath(candidate)?.replace(/\\/g, "/") ?? null;
		if (realCand !== null) {
			if (realTargets.has(realCand)) return true;
			for (const target of rawTargets) {
				const real = tryRealpath(target)?.replace(/\\/g, "/");
				if (real) {
					realTargets.add(real);
					if (real === realCand) return true;
				}
			}
		}
		return false;
	};
}

/**
 * Rewrite pi's `<cwd>\n/path/to/dir\n</cwd>` section with an explicit working-directory directive.
 * Returns the input unchanged if it is not a `<cwd>` block or is already reinforced.
 */
export function reinforceCwdSection(sectionText: string): string {
	const trimmed = sectionText.trim();
	if (!trimmed.startsWith(CWD_OPEN) || !trimmed.endsWith(CWD_CLOSE)) {
		return sectionText;
	}
	const inner = trimmed.slice(CWD_OPEN.length, trimmed.length - CWD_CLOSE.length).trim();
	if (!inner) return sectionText;
	if (inner.startsWith(CWD_REINFORCE_PREFIX) || inner.includes(CWD_REINFORCE_NOTE)) {
		return sectionText;
	}
	return `<cwd>\n${CWD_REINFORCE_PREFIX}${inner}\n${CWD_REINFORCE_NOTE}\n</cwd>`;
}

/**
 * Split pi's rendered `<project_context>` section into extracted global `AGENTS.md` block(s)
 * and any remaining project-local `<project_context>` section.
 */
export function splitProjectContext(
	sectionText: string,
	matchPath: (p: string) => boolean,
): { globalBlocks: string[]; remainingSection: string | null } {
	if (!sectionText.startsWith(PROJECT_OPEN) || !sectionText.endsWith(PROJECT_CLOSE)) {
		return { globalBlocks: [], remainingSection: sectionText };
	}
	let inner = sectionText.slice(PROJECT_OPEN.length, sectionText.length - PROJECT_CLOSE.length);
	const hasHeader = inner.startsWith(PROJECT_HEADER);
	if (hasHeader) inner = inner.slice(PROJECT_HEADER.length);
	if (!inner.startsWith(ENTRY_OPEN_PREFIX) || !inner.endsWith(ENTRY_CLOSE)) {
		return { globalBlocks: [], remainingSection: sectionText };
	}

	const rawParts = inner.split(ENTRY_SEP);
	const globalBlocks: string[] = [];
	const otherEntries: string[] = [];

	for (let i = 0; i < rawParts.length; i++) {
		let chunk = rawParts[i];
		if (i === 0) chunk = chunk.slice(ENTRY_OPEN_PREFIX.length);
		if (i === rawParts.length - 1) chunk = chunk.slice(0, chunk.length - ENTRY_CLOSE.length);
		const pathEnd = chunk.indexOf('">\n');
		if (pathEnd < 0) return { globalBlocks: [], remainingSection: sectionText };
		const entryPath = chunk.slice(0, pathEnd);
		const body = chunk.slice(pathEnd + 3);
		if (matchPath(entryPath)) {
			globalBlocks.push(`<global_instructions path="${entryPath}">\n${body}\n</global_instructions>`);
		} else {
			otherEntries.push(`${ENTRY_OPEN_PREFIX}${entryPath}">\n${body}${ENTRY_CLOSE}`);
		}
	}

	if (globalBlocks.length === 0) {
		return { globalBlocks: [], remainingSection: sectionText };
	}
	if (otherEntries.length === 0) {
		return { globalBlocks, remainingSection: null };
	}
	const prefix = hasHeader ? PROJECT_HEADER : "";
	return {
		globalBlocks,
		remainingSection: `${PROJECT_OPEN}${prefix}${otherEntries.join("\n\n")}${PROJECT_CLOSE}`,
	};
}

type PcAction =
	| { kind: "keep" }
	| { kind: "set"; value: string }
	| { kind: "delete" }
	| { kind: "omit" };

type GlobalAction =
	| { kind: "none" }
	| { kind: "set"; value: string }
	| { kind: "delete" }
	| { kind: "omit" };

type ParsedSystemMessage = {
	msgIndex: number;
	pcAction: PcAction;
	globalAction: GlobalAction;
	activeGlobalAfter: string | null;
	hasExistingGlobal: boolean;
};

function sectionsEqual(
	a: Record<string, string | null>,
	b: Record<string, string | null>,
): boolean {
	const keysA = Object.keys(a);
	const keysB = Object.keys(b);
	if (keysA.length !== keysB.length) return false;
	for (let i = 0; i < keysA.length; i++) {
		const k = keysA[i];
		if (k !== keysB[i] || a[k] !== b[k]) return false;
	}
	return true;
}

function hasContentText(content: unknown): boolean {
	if (typeof content === "string") return content.length > 0;
	if (Array.isArray(content)) {
		return content.some((block) => {
			if (!block || typeof block !== "object") return true;
			const rec = block as { type?: unknown; text?: unknown };
			if (rec.type !== "text") return true;
			return typeof rec.text === "string" && rec.text.length > 0;
		});
	}
	return content !== undefined && content !== null;
}

function isEmptySystemMessage(
	msg: SystemLikeMessage,
	nextSections: Record<string, string | null> | undefined,
): boolean {
	if (hasContentText(msg.content)) return false;
	if (nextSections && Object.keys(nextSections).length > 0) return false;
	if (Array.isArray(msg.toolsAdded) && msg.toolsAdded.length > 0) return false;
	if (Array.isArray(msg.toolsRemoved) && msg.toolsRemoved.length > 0) return false;
	return true;
}

function normalizeOptions(options: Placement | AgentsConfig): AgentsConfig {
	if (typeof options === "string") {
		return { placement: options, reinforceCwd: false };
	}
	return {
		placement: options.placement,
		reinforceCwd: options.reinforceCwd === true,
	};
}

function joinParts(parts: string[]): string {
	return parts.filter((part) => part.length > 0).join("\n\n");
}

function reorderPlainContent(
	content: string,
	config: AgentsConfig,
	matchPath: (p: string) => boolean,
): string | null {
	const { placement, reinforceCwd } = config;
	let body = content;
	let renderedGlobal: string | null = null;

	if (placement !== "default") {
		const startIdx = body.indexOf(PROJECT_OPEN);
		if (startIdx >= 0) {
			const endIdx = body.indexOf(PROJECT_CLOSE, startIdx);
			if (endIdx >= 0) {
				const spanEnd = endIdx + PROJECT_CLOSE.length;
				const span = body.slice(startIdx, spanEnd);
				const { globalBlocks, remainingSection } = splitProjectContext(span, matchPath);
				if (globalBlocks.length > 0) {
					renderedGlobal = globalBlocks.join("\n\n");
					const before = body.slice(0, startIdx).trimEnd();
					const after = body.slice(spanEnd).trimStart();
					body = joinParts([before, remainingSection ?? "", after]);
				}
			}
		}
	}

	if (reinforceCwd) {
		let lastMatch: RegExpExecArray | null = null;
		CWD_BLOCK_RE.lastIndex = 0;
		for (let m = CWD_BLOCK_RE.exec(body); m !== null; m = CWD_BLOCK_RE.exec(body)) {
			lastMatch = m;
		}
		if (lastMatch && lastMatch.index !== undefined) {
			const cwdStart = lastMatch.index;
			const cwdEnd = cwdStart + lastMatch[0].length;
			const reinforced = reinforceCwdSection(lastMatch[0]);
			const before = body.slice(0, cwdStart).trimEnd();
			const after = body.slice(cwdEnd).trimStart();
			body = joinParts([before, after, reinforced]);
		}
	}

	let nextContent = body;
	if (renderedGlobal !== null) {
		nextContent =
			placement === "start"
				? joinParts([renderedGlobal, body])
				: joinParts([body, renderedGlobal]);
	}

	return nextContent === content ? null : nextContent;
}

/**
 * Return a shallowly cloned transcript with the global `AGENTS.md` section repositioned to
 * `"start"` or `"end"` and/or `<cwd>` reinforced, or `null` if nothing changed.
 */
export function reorderSystemMessages<T extends SystemLikeMessage>(
	messages: T[],
	options: Placement | AgentsConfig,
	matchPath: (p: string) => boolean,
): T[] | null {
	const config = normalizeOptions(options);
	const { placement, reinforceCwd } = config;
	if ((placement === "default" && !reinforceCwd) || !Array.isArray(messages) || messages.length === 0) {
		return null;
	}
	const head = messages[0];
	if (!head || head.role !== "system") return null;

	// Structured sections path (standard pi 1.12+ transcript format).
	if (head.sections && typeof head.sections === "object") {
		const sysIndices: number[] = [];
		for (let i = 0; i < messages.length; i++) {
			const msg = messages[i];
			if (msg && msg.role === "system" && msg.sections && typeof msg.sections === "object") {
				sysIndices.push(i);
			}
		}

		// Pass 1: track effective global_agents & non-global project_context across system messages.
		let activeProjectContext: string | null = null;
		let activeGlobal: string | null = null;
		let headHadGlobal = false;
		let globalDeletedAfterHead = false;
		let globalReaddedAfterDelete = false;
		const parsed: ParsedSystemMessage[] = [];

		for (let s = 0; s < sysIndices.length; s++) {
			const msgIndex = sysIndices[s];
			const sec = messages[msgIndex].sections!;
			const hasPc = Object.prototype.hasOwnProperty.call(sec, "project_context");
			const hasExistingGlobal = Object.prototype.hasOwnProperty.call(sec, SECTION_KEY);

			let pcAction: PcAction = { kind: "keep" };
			let globalAction: GlobalAction = { kind: "none" };

			if (placement !== "default") {
				if (hasPc) {
					const pcVal = sec.project_context;
					if (typeof pcVal === "string") {
						const { globalBlocks, remainingSection } = splitProjectContext(pcVal, matchPath);
						const extractedGlobal = globalBlocks.length > 0 ? globalBlocks.join("\n\n") : null;

						if (extractedGlobal === null && activeGlobal === null) {
							// Neither current nor previous state had global instructions; leave project_context as-is.
							pcAction = { kind: "keep" };
							activeProjectContext = pcVal;
						} else {
							if (extractedGlobal !== null) {
								if (extractedGlobal !== activeGlobal) {
									globalAction = { kind: "set", value: extractedGlobal };
									if (s > 0 && globalDeletedAfterHead) globalReaddedAfterDelete = true;
								}
							} else if (activeGlobal !== null) {
								globalAction = { kind: "delete" };
								if (s > 0) globalDeletedAfterHead = true;
							}
							activeGlobal = extractedGlobal;

							if (remainingSection !== null) {
								if (remainingSection !== activeProjectContext) {
									pcAction = { kind: "set", value: remainingSection };
								} else {
									pcAction = { kind: "omit" };
								}
							} else if (activeProjectContext !== null) {
								pcAction = { kind: "delete" };
							} else {
								pcAction = { kind: "omit" };
							}
							activeProjectContext = remainingSection;
						}
					} else if (pcVal === null) {
						if (activeGlobal !== null) {
							globalAction = { kind: "delete" };
							if (s > 0) globalDeletedAfterHead = true;
							activeGlobal = null;
						}
						if (activeProjectContext !== null) {
							pcAction = { kind: "delete" };
							activeProjectContext = null;
						} else {
							pcAction = { kind: "omit" };
						}
					}
				} else if (hasExistingGlobal) {
					const gVal = sec[SECTION_KEY];
					if (typeof gVal === "string") {
						if (gVal !== activeGlobal) {
							globalAction = { kind: "set", value: gVal };
							if (s > 0 && globalDeletedAfterHead) globalReaddedAfterDelete = true;
						}
						activeGlobal = gVal;
					} else if (gVal === null) {
						if (activeGlobal !== null) {
							globalAction = { kind: "delete" };
							if (s > 0) globalDeletedAfterHead = true;
						}
						activeGlobal = null;
					}
				}
			}

			if (s === 0 && activeGlobal !== null) {
				headHadGlobal = true;
			}
			parsed.push({
				msgIndex,
				pcAction,
				globalAction,
				activeGlobalAfter: activeGlobal,
				hasExistingGlobal,
			});
		}

		// Edge Case A (start): resumed session where messages[0] had no global AGENTS.md (or it was
		// later deleted and re-added). Promote the latest global block to the first key of messages[0].
		const promoteStartGlobal =
			placement === "start" &&
			(!headHadGlobal || globalReaddedAfterDelete) &&
			parsed.some((p) => p.globalAction.kind !== "none");

		// Edge Case B (end): detect the latest system message that introduces a brand-new section key
		// into pi-ai's Map replay so global_agents still lands LAST while keeping messages[0] stable
		// when later system messages only update existing keys (e.g. model).
		let lastNewKeyPos = 0;
		if (placement === "end") {
			const knownKeys = new Set<string>();
			for (let s = 0; s < parsed.length; s++) {
				const { msgIndex, pcAction } = parsed[s];
				const sec = messages[msgIndex].sections!;
				for (const [k, v] of Object.entries(sec)) {
					if (k === SECTION_KEY) continue;
					let effVal: string | null = v;
					if (k === "project_context") {
						if (pcAction.kind === "omit") continue;
						if (pcAction.kind === "delete") effVal = null;
						else if (pcAction.kind === "set") effVal = pcAction.value;
					}
					if (effVal === null) {
						knownKeys.delete(k);
					} else if (!knownKeys.has(k)) {
						knownKeys.add(k);
						if (s > 0) lastNewKeyPos = s;
					}
				}
			}
		}

		const deferEndGlobalToPos =
			placement === "end" &&
			lastNewKeyPos > 0 &&
			parsed[lastNewKeyPos].activeGlobalAfter !== null
				? lastNewKeyPos
				: -1;

		let changed = false;
		const updates = new Map<number, T>();
		const droppedIndices = new Set<number>();

		// Rebuild messages[0].sections.
		{
			const headEntry = parsed[0];
			let headGlobalValue: string | null = null;
			if (placement === "start") {
				headGlobalValue = promoteStartGlobal
					? parsed[parsed.length - 1].activeGlobalAfter
					: headEntry.activeGlobalAfter;
			} else if (placement === "end") {
				headGlobalValue = deferEndGlobalToPos > 0 ? null : headEntry.activeGlobalAfter;
			}

			const deferredCwd =
				reinforceCwd && typeof head.sections.cwd === "string"
					? reinforceCwdSection(head.sections.cwd)
					: null;

			const nextHeadSections: Record<string, string | null> = {};
			if (placement === "start" && headGlobalValue !== null) {
				nextHeadSections[SECTION_KEY] = headGlobalValue;
			}
			for (const [k, v] of Object.entries(head.sections)) {
				if (placement !== "default" && k === SECTION_KEY) continue;
				if (placement !== "default" && k === "project_context") {
					if (headEntry.pcAction.kind === "omit") continue;
					if (headEntry.pcAction.kind === "delete") {
						nextHeadSections.project_context = null;
					} else if (headEntry.pcAction.kind === "set") {
						nextHeadSections.project_context = headEntry.pcAction.value;
					} else {
						nextHeadSections.project_context = v;
					}
					continue;
				}
				if (deferredCwd !== null && k === "cwd") continue;
				nextHeadSections[k] = v;
			}
			if (deferredCwd !== null) {
				nextHeadSections.cwd = deferredCwd;
			}
			if (placement === "end" && headGlobalValue !== null) {
				nextHeadSections[SECTION_KEY] = headGlobalValue;
			}

			if (!sectionsEqual(head.sections, nextHeadSections)) {
				updates.set(0, { ...head, sections: nextHeadSections });
				changed = true;
			}
		}

		// Rebuild later system messages.
		for (let s = 1; s < parsed.length; s++) {
			const entry = parsed[s];
			const msg = messages[entry.msgIndex];
			const origSec = msg.sections!;

			let laterGlobalAction: GlobalAction = entry.globalAction;
			if (placement === "default") {
				laterGlobalAction = { kind: "none" };
			} else if (placement === "start" && promoteStartGlobal) {
				laterGlobalAction = { kind: "omit" };
			} else if (placement === "end" && deferEndGlobalToPos > 0) {
				if (s < deferEndGlobalToPos) {
					laterGlobalAction = { kind: "omit" };
				} else if (s === deferEndGlobalToPos) {
					laterGlobalAction = { kind: "set", value: entry.activeGlobalAfter! };
				}
			}

			const nextSections: Record<string, string | null> = {};
			for (const [k, v] of Object.entries(origSec)) {
				if (placement !== "default" && k === SECTION_KEY) continue;
				if (placement !== "default" && k === "project_context") {
					if (entry.pcAction.kind === "omit") continue;
					if (entry.pcAction.kind === "delete") {
						nextSections.project_context = null;
					} else if (entry.pcAction.kind === "set") {
						nextSections.project_context = entry.pcAction.value;
					} else {
						nextSections.project_context = v;
					}
					continue;
				}
				if (reinforceCwd && k === "cwd" && typeof v === "string") {
					nextSections.cwd = reinforceCwdSection(v);
					continue;
				}
				nextSections[k] = v;
			}

			if (laterGlobalAction.kind === "set") {
				nextSections[SECTION_KEY] = laterGlobalAction.value;
			} else if (laterGlobalAction.kind === "delete") {
				nextSections[SECTION_KEY] = null;
			} else if (
				laterGlobalAction.kind === "none" &&
				placement !== "default" &&
				entry.hasExistingGlobal
			) {
				nextSections[SECTION_KEY] = origSec[SECTION_KEY];
			}

			if (!sectionsEqual(origSec, nextSections)) {
				changed = true;
				if (isEmptySystemMessage(msg, nextSections)) {
					droppedIndices.add(entry.msgIndex);
				} else if (Object.keys(nextSections).length === 0) {
					const clone = { ...msg };
					delete clone.sections;
					updates.set(entry.msgIndex, clone);
				} else {
					updates.set(entry.msgIndex, { ...msg, sections: nextSections });
				}
			}
		}

		if (!changed) return null;
		const out: T[] = [];
		for (let i = 0; i < messages.length; i++) {
			if (droppedIndices.has(i)) continue;
			out.push(updates.get(i) ?? messages[i]);
		}
		return out;
	}

	// Plain string fallback when an extension forced a flat `content` system prompt.
	if (typeof head.content === "string") {
		const nextContent = reorderPlainContent(head.content, config, matchPath);
		if (nextContent === null) return null;
		const out = messages.slice();
		out[0] = { ...head, content: nextContent };
		return out;
	}

	return null;
}

export default function (pi: ExtensionAPI) {
	let config: AgentsConfig = readConfig();
	let matchPath = makePathMatcher(defaultGlobalAgentsPath());

	pi.on("session_start", () => {
		config = readConfig();
		matchPath = makePathMatcher(defaultGlobalAgentsPath());
	});

	pi.on("context_with_system", (event) => {
		if (config.placement === "default" && !config.reinforceCwd) return undefined;
		const next = reorderSystemMessages(event.messages as SystemLikeMessage[], config, matchPath);
		return next ? { messages: next } : undefined;
	});
}
