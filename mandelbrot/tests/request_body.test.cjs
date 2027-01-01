const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { runInNewContext } = require("node:vm");
const { test } = require("node:test");

const script = readFileSync(
    new URL("../src/account_settings/bridges_page/request_body.js", `file://${__dirname}/`),
    "utf8",
);

const page = () => {
    const messages = [];
    const window = {
        fetch: () => Promise.resolve(),
        webkit: {
            messageHandlers: {
                mandelbrotRequestBody: {
                    postMessage: (message) => messages.push(message),
                },
            },
        },
    };
    const context = {
        window,
        document: { baseURI: "https://signin.example/" },
        URL,
        URLSearchParams,
        FormData,
        Headers,
        Request,
        ReadableStream,
        TextEncoder,
        TextDecoder,
    };
    runInNewContext(script, context);
    return { messages, window };
};

test("streaming Request bodies stop reading once they exceed the cap", async () => {
    let pulls = 0;
    const { messages, window } = page();
    const body = new ReadableStream({
        pull(controller) {
            pulls += 1;
            controller.enqueue(new Uint8Array(32 * 1024));
            if (pulls === 64) {
                controller.close();
            }
        },
    });
    const request = new Request("https://signin.example/api/login", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body,
        duplex: "half",
    });

    window.fetch(request);
    await new Promise((resolve) => setTimeout(resolve, 50));

    assert.ok(pulls < 64, `read the complete oversized body (${pulls} chunks)`);
    assert.equal(messages.length, 0);
});

test("string and URL-encoded bodies are reported as bounded messages", () => {
    const { messages, window } = page();
    window.fetch("https://signin.example/api/login", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ token: "secret" }),
    });
    window.fetch("https://signin.example/api/form", {
        method: "POST",
        body: new URLSearchParams([["user", "ann"]]),
    });
    const formData = new FormData();
    formData.append("user", "ann");
    window.fetch("https://signin.example/api/form-data", {
        method: "POST",
        body: formData,
    });

    assert.deepEqual(
        messages
            .map((message) => JSON.parse(message))
            .map(({ url, contentType, body }) => ({ url, contentType, body })),
        [
            {
                url: "https://signin.example/api/login",
                contentType: "application/json",
                body: '{"token":"secret"}',
            },
            {
                url: "https://signin.example/api/form",
                contentType: "application/x-www-form-urlencoded",
                body: "user=ann",
            },
            {
                url: "https://signin.example/api/form-data",
                contentType: "application/x-www-form-urlencoded",
                body: "user=ann",
            },
        ],
    );
});

test("oversized string and form bodies are dropped before encoding", () => {
    const { messages, window } = page();
    const formData = new FormData();
    formData.append("value", "x".repeat(8 * 1024));

    window.fetch("https://signin.example/api/string", {
        method: "POST",
        body: "x".repeat(64 * 1024 + 1),
    });
    window.fetch("https://signin.example/api/form", {
        method: "POST",
        body: new URLSearchParams([["value", "x".repeat(8 * 1024)]]),
    });
    window.fetch("https://signin.example/api/form-data", {
        method: "POST",
        body: formData,
    });

    assert.equal(messages.length, 0);
});
