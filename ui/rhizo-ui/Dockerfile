# Linux x86-64 build tools, pinned to the UI toolchain and Cargo.lock.
# Temporary until Docker Hub publishes rust:1.101.0-bookworm
# (rust-lang/docker-rust#309): the published 1.100.1 image plus exactly the
# pinned 1.101.0. Then go back to `FROM rust:1.101.0-bookworm` alone.
FROM rust:1.100.1-bookworm AS build
RUN rustup toolchain install 1.101.0 --profile minimal \
    && rustup default 1.101.0 \
    && rustup toolchain uninstall 1.100.1
RUN rustup target add wasm32-unknown-unknown
RUN curl -fsSL --retry 3 https://github.com/trunk-rs/trunk/releases/download/v0.21.14/trunk-x86_64-unknown-linux-gnu.tar.gz -o trunk.tgz \
    && echo "f2b4680cd239693a646a2795e4633c625328d7b2a044fbe749fa3a2fe9e7036b  trunk.tgz" | sha256sum -c - \
    && tar -C /usr/local/bin -xzf trunk.tgz trunk
RUN curl -fsSL --retry 3 https://github.com/wasm-bindgen/wasm-bindgen/releases/download/0.2.130/wasm-bindgen-0.2.130-x86_64-unknown-linux-musl.tar.gz -o bindgen.tgz \
    && echo "9687f3bb551b9f66f37ed32a40d7913a00f7962db653054e56857bc306c3227f  bindgen.tgz" | sha256sum -c - \
    && tar -C /usr/local/bin -xzf bindgen.tgz --strip-components=1 wasm-bindgen-0.2.130-x86_64-unknown-linux-musl/wasm-bindgen
# Built from the repository root: the root manifest supplies the workspace
# fields the shared build-version crate inherits; its members are not needed.
WORKDIR /app/ui/rhizo-ui
COPY Cargo.toml /app/Cargo.toml
COPY crates/build-info/ /app/crates/build-info/
COPY docs/licensing/assets.json /app/docs/licensing/assets.json
COPY ui/rhizo-ui/Cargo.toml ui/rhizo-ui/Cargo.lock ui/rhizo-ui/Trunk.toml ui/rhizo-ui/index.html ui/rhizo-ui/style.css ui/rhizo-ui/build.rs ./
COPY ui/rhizo-ui/src/ src/
COPY ui/rhizo-ui/styles/ styles/
COPY ui/rhizo-ui/plants/ plants/
COPY ui/rhizo-ui/src-tauri/icons/ src-tauri/icons/
ARG RHIZO_BUILD_VERSION=""
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/app/ui/rhizo-ui/target \
    RHIZO_UI_HUB="" trunk build --release --locked

FROM caddy:2-alpine
COPY ui/rhizo-ui/Caddyfile /etc/caddy/Caddyfile
COPY --from=build /app/ui/rhizo-ui/dist/ /srv/
