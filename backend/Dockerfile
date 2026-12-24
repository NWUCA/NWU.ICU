FROM rust:1.91.1-bookworm AS dependencies
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo 'fn main(){}' > src/main.rs && cargo fetch --locked
ENV CARGO_BUILD_JOBS=4

FROM dependencies AS checks
RUN rustup component add rustfmt clippy
COPY assets/ assets/
COPY migrations/ migrations/
COPY src/ src/
RUN --mount=type=cache,target=/src/target \
    cargo clean --package nwuicu --profile dev && cargo fmt --check && cargo clippy --locked --all-targets -- -D warnings && \
    cargo test --locked && \
    find target/debug/deps -maxdepth 1 -type f -executable -name 'nwuicu-*' -exec cp {} /tmp/ \;

FROM debian:bookworm-slim AS test
COPY --from=checks /tmp/nwuicu-* /tests/
COPY --from=checks /usr/lib/*/libcrypto.so.3 /usr/local/lib/
COPY --from=checks /usr/lib/*/libssl.so.3 /usr/local/lib/
ENV LD_LIBRARY_PATH=/usr/local/lib
WORKDIR /app
CMD ["sh", "-ec", "for test in /tests/*; do \"$test\" --test-threads=1; done"]

FROM dependencies AS build
RUN --mount=type=cache,target=/src/target,sharing=locked cargo build --locked --release
COPY assets/ assets/
COPY migrations/ migrations/
COPY src/ src/
# A git archive may carry older timestamps than a cached build of another
# revision. Rebuild both the library and binary, retaining dependency artifacts.
RUN --mount=type=cache,target=/src/target,sharing=locked \
    cargo clean --package nwuicu --profile release && cargo build --locked --release && \
    cp target/release/nwuicu /nwuicu && \
    mkdir -p /runtime && \
    ldd /nwuicu | awk '{for(i=1;i<=NF;i++)if ($i ~ /^\//)print $i}' | xargs -r cp -L --parents -t /runtime && \
    cp -L --parents /etc/ssl/certs/ca-certificates.crt /usr/share/zoneinfo/Asia/Shanghai /runtime && \
    cp /nwuicu /runtime/
ARG UPLOAD_UID=10001
ARG UPLOAD_GID=10001
RUN mkdir -p /runtime/etc /runtime/app/media /runtime/app/data /runtime/app/guest-uploads /runtime/app/tmp && \
    chown -R "$UPLOAD_UID:$UPLOAD_GID" /runtime/app && \
    printf 'nwuicu:x:%s:%s:NWU.ICU:/app:/sbin/nologin\n' "$UPLOAD_UID" "$UPLOAD_GID" > /runtime/etc/passwd

FROM scratch AS runtime
ARG UPLOAD_UID=10001
ARG UPLOAD_GID=10001
ARG BACKEND_COMMIT=unknown
ARG BACKEND_GITHUB_URL=
LABEL org.opencontainers.image.source=$BACKEND_GITHUB_URL org.opencontainers.image.revision=$BACKEND_COMMIT
COPY --from=build /runtime/ /
COPY deploy/*.conf /app/deploy/
WORKDIR /app
USER $UPLOAD_UID:$UPLOAD_GID
ENV TMPDIR=/app/tmp TZ=Asia/Shanghai
RUN ["/nwuicu","version"]
EXPOSE 8000
CMD ["/nwuicu","serve"]
