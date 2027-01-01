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

    const safeUrlPattern = (pattern) => {
        if (pattern.length > 256) {
            return false;
        }
        let previousIsAtom = false;
        let previousIsQuantifier = false;
        let quantifiers = 0;
        for (let index = 0; index < pattern.length; index += 1) {
            const code = pattern.charCodeAt(index);
            if (code < 0x20 || code > 0x7e) {
                return false;
            }
            const character = pattern[index];
            if (character === "\\") {
                index += 1;
                const escaped = pattern[index];
                if (!escaped || !"\\.^$*+?{}[]()|".includes(escaped)) {
                    return false;
                }
                previousIsAtom = true;
                previousIsQuantifier = false;
            } else if (character === "^" || character === "$") {
                previousIsAtom = false;
                previousIsQuantifier = false;
            } else if (character === ".") {
                previousIsAtom = true;
                previousIsQuantifier = false;
            } else if (
                character === "*" ||
                character === "+" ||
                character === "?"
            ) {
                if (character === "?" && previousIsQuantifier) {
                    previousIsQuantifier = false;
                    continue;
                }
                if (!previousIsAtom || quantifiers !== 0) {
                    return false;
                }
                quantifiers += 1;
                previousIsAtom = false;
                previousIsQuantifier = true;
            } else if ("()|[]{}".includes(character)) {
                return false;
            } else {
                previousIsAtom = true;
                previousIsQuantifier = false;
            }
        }
        return quantifiers === 0 || pattern.startsWith("^");
    };

    const requestedSources = [];
    if (Array.isArray(sources)) {
        for (const source of sources) {
            if (!source || typeof source.name !== "string") {
                continue;
            }
            if (source.url === null) {
                requestedSources.push({ url: null, name: source.name });
            } else if (
                typeof source.url === "string" &&
                safeUrlPattern(source.url)
            ) {
                try {
                    requestedSources.push({
                        url: new RegExp(source.url),
                        name: source.name,
                    });
                } catch {
                    continue;
                }
            }
        }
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

    const skipJsonWhitespace = (body, index) => {
        while (
            body[index] === " " ||
            body[index] === "\t" ||
            body[index] === "\n" ||
            body[index] === "\r"
        ) {
            index += 1;
        }
        return index;
    };

    const jsonStringEnd = (body, start) => {
        for (let index = start + 1; index < body.length; index += 1) {
            if (body[index] === "\\") {
                index += 1;
            } else if (body[index] === '"') {
                return index + 1;
            }
        }
        return -1;
    };

    const jsonValueEnd = (body, start) => {
        if (body[start] === '"') {
            return jsonStringEnd(body, start);
        }
        if (body[start] !== "{" && body[start] !== "[") {
            let end = start;
            while (
                end < body.length &&
                body[end] !== "," &&
                body[end] !== "}" &&
                body[end] !== " " &&
                body[end] !== "\t" &&
                body[end] !== "\n" &&
                body[end] !== "\r"
            ) {
                end += 1;
            }
            return end;
        }
        let depth = 0;
        for (let index = start; index < body.length; index += 1) {
            if (body[index] === '"') {
                index = jsonStringEnd(body, index) - 1;
            } else if (body[index] === "{" || body[index] === "[") {
                depth += 1;
            } else if (body[index] === "}" || body[index] === "]") {
                depth -= 1;
                if (depth === 0) {
                    return index + 1;
                }
            }
        }
        return -1;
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
        // Validate the document, then scan it to preserve numeric lexemes.
        const fields = Object.create(null);
        let index = skipJsonWhitespace(body, 0) + 1;
        while (true) {
            index = skipJsonWhitespace(body, index);
            if (body[index] === "}") {
                break;
            }
            const keyEnd = jsonStringEnd(body, index);
            const name = JSON.parse(body.slice(index, keyEnd));
            const valueStart = skipJsonWhitespace(body, keyEnd) + 1;
            const start = skipJsonWhitespace(body, valueStart);
            const end = jsonValueEnd(body, start);
            if (names.has(name)) {
                const raw = body.slice(start, end);
                if (raw[0] === '"') {
                    fields[name] = JSON.parse(raw);
                } else if (raw === "true" || raw === "false") {
                    fields[name] = raw;
                } else if (
                    raw[0] === "-" ||
                    (raw[0] >= "0" && raw[0] <= "9")
                ) {
                    if (Number.isFinite(Number(raw))) {
                        fields[name] = raw;
                    } else {
                        delete fields[name];
                    }
                } else {
                    delete fields[name];
                }
            }
            index = skipJsonWhitespace(body, end);
            if (body[index] !== ",") {
                break;
            }
            index += 1;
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
