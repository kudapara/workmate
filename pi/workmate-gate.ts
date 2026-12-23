/**
 * Workmate approval gate.
 *
 * Pi runs every tool call with the user's full permissions and never asks. This extension sends
 * each call to the Workmate app before it executes and blocks it unless the app answers "allow".
 * The app decides by policy (crates/core/src/approval.rs) and asks the user when the policy says so.
 *
 * Transport: `ctx.ui.select` becomes an `extension_ui_request` record in RPC mode; Workmate
 * recognises the title prefix and replies with an `extension_ui_response`.
 *
 * It fails closed: no UI, an error, a cancelled dialog or any answer but "allow" blocks the call.
 */

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

const PREFIX = "workmate-gate:";
const DECLINED =
	"Workmate did not approve this action. Do not retry it or try another way to do the same thing; tell the user what you wanted to do and ask how they would like to proceed.";

export default function (pi: ExtensionAPI) {
	pi.on("tool_call", async (event, ctx) => {
		if (!ctx.hasUI) {
			return { block: true, reason: "Workmate is not attached, so no action can be approved." };
		}
		let choice: string | undefined;
		try {
			choice = await ctx.ui.select(PREFIX + JSON.stringify({ tool: event.toolName, input: event.input }), ["allow", "deny"]);
		} catch {
			choice = undefined;
		}
		if (choice !== "allow") {
			return { block: true, reason: DECLINED };
		}
		return undefined;
	});
}
