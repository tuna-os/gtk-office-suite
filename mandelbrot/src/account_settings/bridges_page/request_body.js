(sources) => {
    "use strict";

    const handler = window.webkit?.messageHandlers?.mandelbrotRequestBody;
    if (!handler) {
        return;
    }
    const post = handler.postMessage.bind(handler);
    const stringify = JSON.stringify;

    const MAX_BODY = 64 * 1024;
    const MAX_URL = 8 * 1024;
    const MAX_CONTENT_TYPE = 512;
    const MAX_BODY_CHUNKS = 256;
    const JSON_TYPE = "application/json";
    const FORM = "application/x-www-form-urlencoded";

    const requestedSources = [];
    let hasUnsupportedUrlRegex = false;
    if (Array.isArray(sources)) {
        for (const source of sources) {
            if (!source || typeof source.name !== "string") {
                continue;
            }
            if (source.url === null) {
                requestedSources.push({ url: null, name: source.name });
            } else if (typeof source.url === "string") {
                try {
                    requestedSources.push({
                        url: new RegExp(source.url),
                        name: source.name,
                    });
                } catch {
                    hasUnsupportedUrlRegex = true;
                }
            }
        }
    }
    if (hasUnsupportedUrlRegex) {
        post(stringify({ type: "unsupported_url_regex" }));
        return;
    }

    const namesForUrl = (url) => {
        const names = new Set();
        for (const source of requestedSources) {
            if (source.url === null || source.url.test(url)) {
                names.add(source.name);
            }
        }
        return names;
    };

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
        try {
            const result = new URL(source, base).href;
            return result.length <= MAX_URL ? result : null;
        } catch {
            return null;
        }
    };

    const isUrl = (url) => typeof url === "string" || url instanceof URL;

    const boundedBody = (body) => (
        typeof body === "string" &&
        body.length <= MAX_BODY &&
        new TextEncoder().encode(body).length <= MAX_BODY
    );

    const formWithinBound = (params) => {
        let encodedBound = 0;
        for (const [name, value] of params) {
            encodedBound += 9 * (name.length + value.length) + 2;
            if (encodedBound > MAX_BODY) {
                return false;
            }
        }
        return true;
    };

    const jsonFields = (body, names) => {
        let parsed;
        try {
            parsed = JSON.parse(body);
        } catch {
            return null;
        }
        if (parsed === null || typeof parsed !== "object" || Array.isArray(parsed)) {
            return null;
        }
        const fields = Object.create(null);
        for (const name of names) {
            if (!Object.prototype.hasOwnProperty.call(parsed, name)) {
                continue;
            }
            const value = parsed[name];
            if (
                typeof value === "string" ||
                typeof value === "number" ||
                typeof value === "boolean"
            ) {
                fields[name] = typeof value === "string" ? value : String(value);
            }
        }
        return fields;
    };

    const formFields = (body, names) => {
        const params = new URLSearchParams(body);
        const fields = Object.create(null);
        for (const [name, value] of params) {
            if (
                names.has(name) &&
                !Object.prototype.hasOwnProperty.call(fields, name)
            ) {
                fields[name] = value;
            }
        }
        return fields;
    };

    const send = (url, fields) => {
        if (Object.keys(fields).length === 0) {
            return;
        }
        const body = stringify(fields);
        if (!boundedBody(body)) {
            return;
        }
        // Only bridge-requested field names cross into the app.
        post(stringify({ type: "body", url, contentType: JSON_TYPE, body }));
    };

    const report = (url, contentType, body, names = namesForUrl(url)) => {
        if (names.size === 0) {
            return;
        }
        if (body instanceof URLSearchParams) {
            const essence = contentType?.split(";")[0].trim().toLowerCase();
            if (contentType !== null && essence !== FORM) {
                return;
            }
            if (!formWithinBound(body)) {
                return;
            }
            body = body.toString();
            contentType ??= FORM;
        }
        if (typeof contentType !== "string" || contentType.length > MAX_CONTENT_TYPE) {
            return;
        }
        const essence = contentType.split(";")[0].trim().toLowerCase();
        if (essence !== JSON_TYPE && essence !== FORM) {
            return;
        }
        if (!boundedBody(body)) {
            return;
        }
        const fields = essence === JSON_TYPE
            ? jsonFields(body, names)
            : formFields(body, names);
        if (fields) {
            send(url, fields);
        }
    };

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

    const readRequestBody = async (request, url, contentType, names) => {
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
            const body = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
            report(url, contentType, body, names);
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
        const names = namesForUrl(url);
        if (names.size === 0) {
            return;
        }
        const body = init?.body;
        const headers = init?.headers;
        const contentType = headers
            ? headerType(headers)
            : headerValue(request?.headers.get("content-type") ?? null);
        if (body !== undefined && body !== null) {
            report(url, contentType, body, names);
        } else if (request && !request.bodyUsed && request.body && contentType) {
            const essence = contentType.split(";")[0].trim().toLowerCase();
            if (essence === JSON_TYPE || essence === FORM) {
                void readRequestBody(request, url, contentType, names);
            }
        }
    };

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
}
