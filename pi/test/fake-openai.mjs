// A stand-in for an OpenAI-compatible model endpoint, used by crates/core/tests/pi_gate.rs and
// crates/computer/tests/pi_computer.rs. It prints its port on stdout.
//
// Default: the first chat completion asks to run one bash command (taken from FAKE_COMMAND); once
// the conversation contains a tool result, it answers with plain text.
//
// FAKE_MODE=text: it answers every request with FAKE_REPLY and logs the messages it was sent.
//
// FAKE_MODE=computer: it asks for the window list, then for the state of the first window in
// that list, then answers with plain text. Each request is summarised as one JSON line in
// FAKE_LOG: the tools declared, the system prompt, and how many images the conversation carried.

import fs from "node:fs";
import http from "node:http";

const command = process.env.FAKE_COMMAND ?? "echo hello";
const mode = process.env.FAKE_MODE ?? "bash";
const log = process.env.FAKE_LOG;

const text = (content) => (typeof content === "string" ? content : (content ?? []).map((part) => part.text ?? "").join(""));
const images = (messages) =>
	messages.flatMap((m) => (Array.isArray(m.content) ? m.content : [])).filter((part) => part.type === "image_url").length;
const toolCall = (id, name, args) => ({ index: 0, id, type: "function", function: { name, arguments: JSON.stringify(args) } });

// The next step of the computer-use conversation: a tool call, or null when it is time to reply.
function computerStep(messages) {
	const results = messages.filter((m) => m.role === "tool").map((m) => text(m.content));
	if (results.length === 0) return toolCall("call_1", "mcp__computer__list_windows", {});
	if (results.length > 1) return null;
	// macOS lists "(pid 12) ... [window_id: 34]", Linux "window_id=34 pid=12".
	const window = results[0].match(/window_id[=:]\s*(\d+)/);
	const pid = results[0].match(/pid[= ](\d+)/);
	if (!window || !pid) return null;
	return toolCall("call_2", "mcp__computer__get_window_state", { pid: Number(pid[1]), window_id: Number(window[1]) });
}

function sse(res, chunks) {
	res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache" });
	for (const chunk of chunks) res.write(`data: ${JSON.stringify(chunk)}\n\n`);
	res.write("data: [DONE]\n\n");
	res.end();
}

const chunk = (delta, finish_reason = null) => ({
	id: "chatcmpl-fake",
	object: "chat.completion.chunk",
	created: 0,
	model: "fake-model",
	choices: [{ index: 0, delta, finish_reason }],
});

const server = http.createServer((req, res) => {
	let body = "";
	req.on("data", (d) => (body += d));
	req.on("end", () => {
		if (req.method !== "POST" || !req.url.endsWith("/chat/completions")) {
			res.writeHead(404).end();
			return;
		}
		const request = JSON.parse(body);
		const messages = request.messages ?? [];
		if (log) {
			const tools = (request.tools ?? []).map((t) => t.function?.name);
			const system = messages.filter((m) => m.role === "system" || m.role === "developer").map((m) => text(m.content)).join("\n");
			fs.appendFileSync(log, `${JSON.stringify({ tools, system, images: images(messages), toolResults: messages.filter((m) => m.role === "tool").length })}\n`);
		}
		if (mode === "text") {
			// Answers every request with FAKE_REPLY, and logs what it was asked.
			if (log) fs.appendFileSync(log, `${JSON.stringify({ asked: messages.map((m) => ({ role: m.role, text: text(m.content) })) })}\n`);
			sse(res, [chunk({ role: "assistant", content: process.env.FAKE_REPLY ?? "Done." }), chunk({}, "stop")]);
			return;
		}
		if (mode === "computer") {
			const call = computerStep(messages);
			if (call) sse(res, [chunk({ role: "assistant", content: null, tool_calls: [call] }), chunk({}, "tool_calls")]);
			else sse(res, [chunk({ role: "assistant", content: "All done." }), chunk({}, "stop")]);
			return;
		}
		if (messages.some((m) => m.role === "tool")) {
			sse(res, [chunk({ role: "assistant", content: "All done." }), chunk({}, "stop")]);
		} else {
			const call = { index: 0, id: "call_1", type: "function", function: { name: "bash", arguments: JSON.stringify({ command }) } };
			sse(res, [chunk({ role: "assistant", content: null, tool_calls: [call] }), chunk({}, "tool_calls")]);
		}
	});
});

server.listen(0, "127.0.0.1", () => console.log(server.address().port));
