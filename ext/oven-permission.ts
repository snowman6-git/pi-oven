/**
 * pi-oven permission gate.
 *
 * auto   - every tool runs without asking (pi's default behaviour).
 * manual - tools that can change things ask the web UI first; read-only tools still run.
 *
 * The web UI switches mode with `/oven-permission auto|manual`, and reads it back from the
 * "oven-permission" status. Questions use ctx.ui.confirm, which pi forwards to the browser.
 *
 * The mode is kept in a file the server names (PI_OVEN_PERMISSION_FILE), shared by every session and device:
 * a pi that starts with no browser attached is already in the chosen mode. "auto-default" means nothing was
 * ever chosen (the web UI may then bring over the choice it kept from before).
 */
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";
import { mkdirSync, readFileSync, renameSync, unlinkSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";

type Mode = "auto" | "manual";
const READ_ONLY = new Set(["read", "grep", "find", "ls", "get_goal", "symbol_search", "project_report", "module_report", "read_symbol", "read_enclosing"]);

export default function (pi: ExtensionAPI) {
	const file = process.env.PI_OVEN_PERMISSION_FILE;
	const saved = (): Mode | null => {
		try {
			const v = file ? readFileSync(file, "utf8").trim() : "";
			return v === "manual" || v === "auto" ? v : null;
		} catch {
			return null;
		}
	};
	let chosen = saved() !== null;
	let mode: Mode = saved() ?? (process.env.PI_OVEN_PERMISSION === "manual" ? "manual" : "auto");
	const status = () => (chosen ? mode : `${mode}-default`);

	let tmpSeq = 0;
	const describe = (name: string, input: unknown): string => {
		const inp = input && typeof input === "object" ? (input as Record<string, unknown>) : {};
		if (name === "bash" || name === "powershell") {
			const cmd = String(inp.command ?? "");
			return cmd.length > 2000 ? `${cmd.slice(0, 2000)}\n… (+${cmd.length - 2000} chars)` : cmd;
		}
		if (typeof inp.path === "string") return `${name} ${inp.path}`;
		const first = Object.values(inp).find((v) => typeof v === "string") as string | undefined;
		return first ? `${name}: ${first.slice(0, 300)}` : name;
	};

	const syncSaved = () => {
		const now = saved();
		if (now && (!chosen || now !== mode)) {
			mode = now;
			chosen = true;
			return true;
		}
		return false;
	};

	pi.registerCommand("oven-permission", {
		description: "Set tool permission: auto or manual",
		handler: async (arg, ctx) => {
			const next = String(arg ?? "").trim();
			if (next === "auto" || next === "manual") {
				mode = next;
				chosen = true;
				if (file) {
					const tmp = `${file}.${process.pid}.${Date.now()}.${++tmpSeq}.tmp`;
					try {
						mkdirSync(dirname(file), { recursive: true });
						writeFileSync(tmp, mode);
						renameSync(tmp, file);
					} catch {
						try {
							unlinkSync(tmp);
						} catch {
							/* ignore cleanup error */
						}
						/* this process still follows it */
					}
				}
			}
			ctx.ui.setStatus("oven-permission", status());
		},
	});

	pi.on("session_start", async (_event, ctx) => {
		syncSaved();
		ctx.ui.setStatus("oven-permission", status());
	});

	pi.on("tool_call", async (event, ctx) => {
		if (syncSaved()) {
			ctx.ui.setStatus("oven-permission", status());
		}
		if (mode !== "manual" || READ_ONLY.has(event.toolName)) return undefined;
		if (!ctx.hasUI) return { block: true, reason: "Manual permission mode needs a UI to confirm" };
		// pi-oven's page words this title in its own language (it knows this exact shape)
		const ok = await ctx.ui.confirm(`Allow ${event.toolName} to run?`, describe(event.toolName, event.input));
		return ok ? undefined : { block: true, reason: "The user declined this tool call" };
	});
}
