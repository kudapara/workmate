// Run with: node --experimental-strip-types --test pi/test/screens.test.mjs
import assert from "node:assert/strict";
import { test } from "node:test";
import { dropOldScreenshots, NOTE } from "../workmate-screens.ts";

const shot = (n) => ({ role: "toolResult", content: [{ type: "text", text: `window ${n}` }, { type: "image", data: `img${n}`, mimeType: "image/png" }] });
const images = (messages) => messages.flatMap((m) => (Array.isArray(m.content) ? m.content : [])).filter((b) => b.type === "image").map((b) => b.data);

test("keeps the newest two screenshots and notes the rest", () => {
	const messages = [{ role: "user", content: "go" }, shot(1), { role: "assistant", content: [{ type: "text", text: "ok" }] }, shot(2), shot(3), shot(4)];
	const before = JSON.stringify(messages);
	const out = dropOldScreenshots(messages);
	assert.deepEqual(images(out), ["img3", "img4"]);
	assert.deepEqual(out[1].content, [{ type: "text", text: "window 1" }, { type: "text", text: NOTE }]);
	assert.equal(out.length, messages.length);
	assert.equal(JSON.stringify(messages), before, "the caller's messages are not modified");
});

test("leaves short conversations and the user's own pictures alone", () => {
	assert.equal(dropOldScreenshots([shot(1), shot(2)]), undefined);
	const mine = { role: "user", content: [{ type: "image", data: "mine", mimeType: "image/png" }] };
	const out = dropOldScreenshots([mine, shot(1), shot(2), shot(3)]);
	assert.deepEqual(images(out), ["mine", "img2", "img3"]);
});
