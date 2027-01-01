const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { runInNewContext } = require("node:vm");
const { test } = require("node:test");

const script = readFileSync(
    new URL("../src/account_settings/bridges_page/request_body.js", `file://${__dirname}/`),
    "utf8",
);

const defaultSources = [
    "token",
    "user",
    "device",
    "other",
    "value",
].map((name) => ({ url: "^https://signin.example/api/", name }));

const page = (sources = defaultSources) => {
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
    runInNewContext(`(${script})(${JSON.stringify(sources)});`, context);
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

test("JSON and URL-encoded bodies are reported; other types are ignored", () => {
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
    window.fetch("https://signin.example/api/text", {
        method: "POST",
        headers: { "content-type": "text/plain" },
        body: "user=not-requested",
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
                contentType: "application/json",
                body: '{"user":"ann"}',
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
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ value: "x".repeat(64 * 1024 + 1) }),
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

test("requests outside every requested URL are not reported", () => {
    const { messages, window } = page([
        { url: "^https://signin.example/api/login$", name: "token" },
    ]);

    window.fetch("https://signin.example/api/other", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ token: "secret" }),
    });

    assert.equal(messages.length, 0);
});

test("only requested fields are posted from JSON and URL-encoded bodies", () => {
    const { messages, window } = page([
        { url: "^https://signin.example/api/", name: "token" },
        { url: "^https://signin.example/api/json$", name: "count" },
        { url: "^https://signin.example/api/json$", name: "enabled" },
    ]);

    window.fetch("https://signin.example/api/json", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
            token: "secret",
            count: 7,
            enabled: true,
            password: "do-not-send",
        }),
    });
    window.fetch("https://signin.example/api/form", {
        method: "POST",
        headers: { "content-type": "application/x-www-form-urlencoded" },
        body: "token=secret&password=do-not-send&token=second",
    });

    assert.deepEqual(
        messages.map((message) => {
            const { body, contentType, url } = JSON.parse(message);
            return {
                url,
                contentType,
                body: JSON.parse(body),
            };
        }),
        [
            {
                url: "https://signin.example/api/json",
                contentType: "application/json",
                body: { token: "secret", count: "7", enabled: "true" },
            },
            {
                url: "https://signin.example/api/form",
                contentType: "application/json",
                body: { token: "secret" },
            },
        ],
    );
});

test("unsupported URL regexes do not block a compatible source for the same field", () => {
    const { messages, window } = page([
        { url: "[", name: "token" },
        { url: "^https://signin\\.example/api/", name: "token" },
    ]);

    window.fetch("https://signin.example/api/login", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ token: "secret" }),
    });

    assert.deepEqual(messages.map((message) => JSON.parse(message)), [
        {
            type: "body",
            url: "https://signin.example/api/login",
            contentType: "application/json",
            body: '{"token":"secret"}',
        },
    ]);
});

test("an invalid URL regex matches nothing and posts no message", () => {
    const { messages, window } = page([{ url: "[", name: "token" }]);

    window.fetch("https://signin.example/api/login", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ token: "secret" }),
    });

    assert.equal(messages.length, 0);
});

test("mismatched and backtracking-prone URL regexes are ignored", () => {
    const cases = [
        {
            source: "^https://signin\\.example/api/login\\z",
            url: "https://signin.example/api/loginz",
        },
        {
            source: "^https://signin\\.example/api/\\w+$",
            url: "https://signin.example/api/é",
        },
        {
            source: "^https://signin\\.example/api/(a+)+$",
            url: "https://signin.example/api/aaaa",
        },
    ];

    for (const { source, url } of cases) {
        const { messages, window } = page([{ url: source, name: "token" }]);

        window.fetch(url, {
            method: "POST",
            headers: { "content-type": "application/json" },
            body: JSON.stringify({ token: "secret" }),
        });

        assert.equal(messages.length, 0, `unexpected report for ${source}`);
    }
});

test("JSON number lexemes are preserved when fields are re-encoded", () => {
    const { messages, window } = page([{ url: null, name: "token" }]);

    window.fetch("https://signin.example/api/login", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: '{"token":9007199254740993}',
    });

    assert.deepEqual(
        messages.map((message) => JSON.parse(JSON.parse(message).body)),
        [{ token: "9007199254740993" }],
    );
});

test("a source without a URL regex matches any absolute request URL", () => {
    const { messages, window } = page([{ url: null, name: "token" }]);

    window.fetch("/api/login", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ token: "secret" }),
    });

    assert.deepEqual(JSON.parse(messages[0]), {
        type: "body",
        url: "https://signin.example/api/login",
        contentType: "application/json",
        body: '{"token":"secret"}',
    });
});

test("unmatched Request bodies are not read", async () => {
    let pulls = 0;
    const { messages, window } = page([
        { url: "^https://signin.example/api/login$", name: "token" },
    ]);
    const request = new Request("https://signin.example/api/other", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: new ReadableStream({
            pull(controller) {
                pulls += 1;
                controller.enqueue(new Uint8Array([1]));
            },
        }),
        duplex: "half",
    });
    await new Promise((resolve) => setTimeout(resolve, 0));
    const pullsBeforeFetch = pulls;

    window.fetch(request);
    await new Promise((resolve) => setTimeout(resolve, 50));

    assert.equal(pulls, pullsBeforeFetch);
    assert.equal(messages.length, 0);
});
