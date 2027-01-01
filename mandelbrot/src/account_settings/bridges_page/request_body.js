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

    // The largest body that is posted, in bytes.
    const MAX_BODY = 64 * 1024;
    const FORM = "application/x-www-form-urlencoded";
    const TEXT = "text/plain;charset=UTF-8";

    const absolute = (url) => new URL(url, document.baseURI).href;

    // Only what can be read without consuming or changing anything.
    const isUrl = (url) => typeof url === "string" || url instanceof URL;

    const send = (url, contentType, body) => {
        // A string has at least as many bytes as UTF-16 units.
        if (body.length > MAX_BODY || new TextEncoder().encode(body).length > MAX_BODY) {
            return;
        }
        post(stringify({ url, contentType, body }));
    };

    // `contentType` is what the page set, or null.
    const report = (url, contentType, body) => {
        if (typeof body === "string") {
            send(url, contentType ?? TEXT, body);
        } else if (body instanceof URLSearchParams) {
            send(url, contentType ?? FORM, body.toString());
        } else if (body instanceof FormData) {
            // The text fields only, as a URL-encoded form.
            const fields = new URLSearchParams();
            for (const [name, value] of body) {
                if (typeof value === "string") {
                    fields.append(name, value);
                }
            }
            send(url, FORM, fields.toString());
        }
    };

    // The content type in the `headers` of a `fetch`, read without consuming
    // an iterator.
    const headerType = (headers) => {
        if (headers instanceof Headers) {
            return headers.get("content-type");
        }
        const pairs = Array.isArray(headers) ? headers : Object.entries(headers ?? {});
        const pair = pairs.find((p) => String(p[0]).toLowerCase() === "content-type");
        return pair ? String(pair[1]) : null;
    };

    const reportFetch = (input, init) => {
        const request = input instanceof Request ? input : null;
        if (!request && !isUrl(input)) {
            return;
        }
        const url = request ? request.url : absolute(input);
        const body = init?.body;
        const headers = init?.headers;
        const contentType = headers
            ? headerType(headers)
            : (request?.headers.get("content-type") ?? null);
        if (body !== undefined && body !== null) {
            report(url, contentType, body);
        } else if (request && !request.bodyUsed && contentType) {
            // Not a multipart body, which may hold files.
            const essence = contentType.split(";")[0].trim().toLowerCase();
            if (essence === "application/json" || essence === FORM) {
                // A copy, taken before `fetch` consumes the request.
                request.clone().text().then((text) => send(url, contentType, text)).catch(() => {});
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
            opened.set(request, { url: absolute(url), contentType: null });
        } else {
            opened.delete(request);
        }
    });
    wrap(xhr, "setRequestHeader", null, (request, [name, value]) => {
        const state = opened.get(request);
        if (state && String(name).toLowerCase() === "content-type") {
            state.contentType = String(value);
        }
    });
    wrap(xhr, "send", (request, [body]) => {
        const state = opened.get(request);
        if (state) {
            report(state.url, state.contentType, body);
        }
    });
})();
