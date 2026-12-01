# mautrix-go bridgev2 dummy bridge for the Mandelbrot bridges e2e stack.
# Built from beeper/dummybridge at a pinned commit (no published image is
# pinned by digest, and the upstream repository ships no licence file, so
# nothing is vendored here: only built).
#
# Two test-only changes are applied to the checkout:
#  * the display_and_wait login long-polls https://random.mau.fi, which
#    would make CI depend on a third-party service; point it at the
#    daw-stub container instead.
#  * contacts.go adds a contact list (see that file).
FROM docker.io/library/golang:1-alpine3.24 AS builder
ARG DUMMYBRIDGE_REF=f96de85b8c2cae6a8530a26e0e51835df5168385
RUN apk add --no-cache build-base olm-dev git
RUN git init /build && cd /build \
    && git remote add origin https://github.com/beeper/dummybridge.git \
    && git fetch --depth 1 origin "$DUMMYBRIDGE_REF" \
    && git checkout --detach FETCH_HEAD
WORKDIR /build
COPY contacts.go pkg/connector/contacts.go
RUN grep -q 'https://random.mau.fi/dummy/api/daw_wait/' pkg/connector/login.go \
    && sed -i 's#https://random.mau.fi/dummy/api/daw_wait/#http://daw-stub:8080/daw_wait/#' pkg/connector/login.go
ENV CGO_ENABLED=1
RUN go build -o /usr/bin/dummybridge ./cmd/dummybridge

FROM docker.io/library/alpine:3.24
RUN apk add --no-cache ca-certificates olm yq
COPY --from=builder /usr/bin/dummybridge /usr/bin/dummybridge
COPY entrypoint.sh /entrypoint.sh
ENTRYPOINT ["/bin/sh", "/entrypoint.sh"]
