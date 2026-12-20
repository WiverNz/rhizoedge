# Linux x86-64 build tools, pinned to the UI toolchain and Cargo.lock.
FROM rust:1.100.1-bookworm AS build
RUN rustup target add wasm32-unknown-unknown
RUN curl -fsSL --retry 3 https://github.com/trunk-rs/trunk/releases/download/v0.21.14/trunk-x86_64-unknown-linux-gnu.tar.gz -o trunk.tgz \
    && echo "f2b4680cd239693a646a2795e4633c625328d7b2a044fbe749fa3a2fe9e7036b  trunk.tgz" | sha256sum -c - \
    && tar -C /usr/local/bin -xzf trunk.tgz trunk
RUN curl -fsSL --retry 3 https://github.com/wasm-bindgen/wasm-bindgen/releases/download/0.2.130/wasm-bindgen-0.2.130-x86_64-unknown-linux-musl.tar.gz -o bindgen.tgz \
    && echo "9687f3bb551b9f66f37ed32a40d7913a00f7962db653054e56857bc306c3227f  bindgen.tgz" | sha256sum -c - \
    && tar -C /usr/local/bin -xzf bindgen.tgz --strip-components=1 wasm-bindgen-0.2.130-x86_64-unknown-linux-musl/wasm-bindgen
WORKDIR /app
COPY Cargo.toml Cargo.lock Trunk.toml index.html style.css ./
COPY src/ src/
COPY src-tauri/icons/ src-tauri/icons/
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/app/target \
    RHIZO_UI_EDGE="" trunk build --release --locked

FROM caddy:2-alpine
COPY Caddyfile /etc/caddy/Caddyfile
COPY --from=build /app/dist/ /srv/
