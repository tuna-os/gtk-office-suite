// Reports the bodies of the requests a sign-in page sends, for the
// `request_body` source of a cookie login (#3486).
//
// Runs in the page's own JavaScript world, so the page can see it and can call
// the message handler itself. The app decides which URLs and fields count.
//
// Never changes what a request does, and writes nothing to the console: the
// bodies hold the user's credentials.
(() => {
    "use strict";

    const handler = window.webkit?.messageHandlers?.mandelbrotRequestBody;
    if (!handler) {
        return;
    }
    const post = handler.postMessage.bind(handler);
    const stringify = JSON.stringify;

    // The largest body that is read or posted, in bytes.
    const MAX_BODY = 64 * 1024;
    const MAX_URL = 8 * 1024;
    const MAX_CONTENT_TYPE = 512;
    const MAX_BODY_CHUNKS = 256;
    const FORM = "application/x-www-form-urlencoded";
    const TEXT = "text/plain;charset=UTF-8";

    const absolute = (url) => {
        const source = url instanceof URL ? url.href : url;
        const base = document.baseURI;
        if (
            typeof source !== "string" ||
            source.length > MAX_URL ||
            base.length > MAX_URL
        ) {
            return null;
        }
        const result = new URL(source, base).href;
        return result.length <= MAX_URL ? result : null;
    };

    // Only what can be read without consuming or changing anything.
    const isUrl = (url) => typeof url === "string" || url instanceof URL;

    const send = (url, contentType, body) => {
        // Check the code-unit bound before encoding: encoding allocates a copy.
        if (
            typeof url !== "string" ||
            url.length > MAX_URL ||
            typeof contentType !== "string" ||
            contentType.length > MAX_CONTENT_TYPE ||
            typeof body !== "string" ||
            body.length > MAX_BODY ||
            new TextEncoder().encode(body).length > MAX_BODY
        ) {
            return;
        }
        post(stringify({ url, contentType, body }));
    };

    // `contentType` is what the page set, or null.
    const report = (url, contentType, body) => {
        if (typeof body === "string") {
            send(url, contentType ?? TEXT, body);
        } else if (body instanceof URLSearchParams) {
            let encodedBound = 0;
            for (const [name, value] of body) {
                encodedBound += 9 * (name.length + value.length) + 2;
                if (encodedBound > MAX_BODY) {
                    return;
                }
            }
            send(url, contentType ?? FORM, body.toString());
        } else if (body instanceof FormData) {
            // The text fields only, as a URL-encoded form.
            const fields = new URLSearchParams();
            let encodedBound = 0;
            for (const [name, value] of body) {
                if (typeof value === "string") {
                    encodedBound += 9 * (name.length + value.length) + 2;
                    if (encodedBound > MAX_BODY) {
                        return;
                    }
                    fields.append(name, value);
                }
            }
            send(url, FORM, fields.toString());
        }
    };

    // The content type in the `headers` of a `fetch`, read without consuming
    // an iterator.
    const headerValue = (value) => (
        typeof value === "string" && value.length <= MAX_CONTENT_TYPE ? value : null
    );

    const headerType = (headers) => {
        if (headers instanceof Headers) {
            return headerValue(headers.get("content-type"));
        }
        if (Array.isArray(headers)) {
            for (const pair of headers) {
                if (
                    Array.isArray(pair) &&
                    typeof pair[0] === "string" &&
                    pair[0].toLowerCase() === "content-type"
                ) {
                    return headerValue(pair[1]);
                }
            }
        } else if (headers && typeof headers === "object") {
            for (const name in headers) {
                if (
                    Object.prototype.hasOwnProperty.call(headers, name) &&
                    name.toLowerCase() === "content-type"
                ) {
                    return headerValue(headers[name]);
                }
            }
        }
        return null;
    };

    const readRequestBody = async (request, url, contentType) => {
        try {
            const reader = request.clone().body?.getReader();
            if (!reader) {
                return;
            }
            const chunks = [];
            let length = 0;
            while (true) {
                const { done, value } = await reader.read();
                if (done) {
                    break;
                }
                if (
                    chunks.length === MAX_BODY_CHUNKS ||
                    value.byteLength > MAX_BODY - length
                ) {
                    reader.cancel().catch(() => {});
                    return;
                }
                chunks.push(value);
                length += value.byteLength;
            }
            const bytes = new Uint8Array(length);
            let offset = 0;
            for (const chunk of chunks) {
                bytes.set(chunk, offset);
                offset += chunk.byteLength;
            }
            send(url, contentType, new TextDecoder().decode(bytes));
        } catch {
            // The request itself continues; body reporting is best-effort.
        }
    };

    const reportFetch = (input, init) => {
        const request = input instanceof Request ? input : null;
        if (!request && !isUrl(input)) {
            return;
        }
        const url = request
            ? (request.url.length <= MAX_URL ? request.url : null)
            : absolute(input);
        if (!url) {
            return;
        }
        const body = init?.body;
        const headers = init?.headers;
        const contentType = headers
            ? headerType(headers)
            : headerValue(request?.headers.get("content-type") ?? null);
        if (body !== undefined && body !== null) {
            report(url, contentType, body);
        } else if (request && !request.bodyUsed && request.body && contentType) {
            // Not a multipart body, which may hold files.
            const essence = contentType.split(";")[0].trim().toLowerCase();
            if (essence === "application/json" || essence === FORM) {
                // Read a clone only up to the cap, leaving the request itself
                // untouched for fetch.
                void readRequestBody(request, url, contentType);
            }
        }
    };

    // A proxy keeps the function's name, length and `this`.
    const wrap = (object, name, before, after) => {
        const original = object?.[name];
        if (typeof original !== "function") {
            return;
        }
        object[name] = new Proxy(original, {
            apply(target, self, args) {
                try {
                    before?.(self, args);
                } catch {
                    // The page's request goes ahead regardless.
                }
                const result = Reflect.apply(target, self, args);
                try {
                    after?.(self, args);
                } catch {
                    // As above.
                }
                return result;
            },
        });
    };

    wrap(window, "fetch", (_, [input, init]) => reportFetch(input, init));

    // What each `XMLHttpRequest` was opened with.
    const opened = new WeakMap();
    const xhr = window.XMLHttpRequest?.prototype;
    wrap(xhr, "open", null, (request, [, url]) => {
        if (isUrl(url)) {
            const resolved = absolute(url);
            if (resolved) {
                opened.set(request, { url: resolved, contentType: null });
            } else {
                opened.delete(request);
            }
        } else {
            opened.delete(request);
        }
    });
    wrap(xhr, "setRequestHeader", null, (request, [name, value]) => {
        const state = opened.get(request);
        if (
            state &&
            typeof name === "string" &&
            name.length <= 128 &&
            name.toLowerCase() === "content-type"
        ) {
            state.contentType = headerValue(value);
        }
    });
    wrap(xhr, "send", (request, [body]) => {
        const state = opened.get(request);
        if (state) {
            report(state.url, state.contentType, body);
        }
    });
})();
