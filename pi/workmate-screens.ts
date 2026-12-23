/**
 * Keeps only the newest screenshots in what is sent to the model.
 *
 * Computer use returns a screenshot with almost every step, and the whole conversation is sent
 * again on each model call. A dozen steps in, the request is megabytes of pictures the model no
 * longer needs, and providers start refusing it. Only the latest views of the screen matter for
 * the next decision, so older pictures in tool results are replaced by a one-line note. The saved
 * session is untouched: this changes what one request carries, not the history.
 */

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

/** How many of the newest tool-result pictures stay. */
export const KEEP = 2;
export const NOTE = "[An earlier screenshot was here. It was dropped to save space; read the window again if you need a current view.]";

type Block = { type: string; [key: string]: unknown };
type Message = { role?: string; content?: unknown };

/** Returns the messages with all but the newest `keep` tool-result images replaced by a note, or `undefined` when nothing changes. */
export function dropOldScreenshots<T extends Message>(messages: T[], keep = KEEP): T[] | undefined {
	let seen = 0;
	let changed = false;
	const out = messages.slice();
	for (let i = out.length - 1; i >= 0; i--) {
		const message = out[i];
		if (message.role !== "toolResult" || !Array.isArray(message.content)) continue;
		const content = (message.content as Block[]).slice();
		let touched = false;
		for (let j = content.length - 1; j >= 0; j--) {
			if (content[j]?.type !== "image") continue;
			seen++;
			if (seen > keep) {
				content[j] = { type: "text", text: NOTE };
				touched = true;
			}
		}
		if (touched) {
			out[i] = { ...message, content };
			changed = true;
		}
	}
	return changed ? out : undefined;
}

export default function (pi: ExtensionAPI) {
	pi.on("context", async (event) => {
		const messages = dropOldScreenshots(event.messages as Message[]);
		return messages ? { messages: messages as typeof event.messages } : undefined;
	});
}
