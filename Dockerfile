FROM rust:1.88-bookworm AS build
WORKDIR /app
COPY Cargo.* ./
RUN mkdir src && echo 'fn main(){}' > src/main.rs && cargo build --locked --release && rm src/main.rs
COPY src src
COPY web web
RUN touch src/main.rs && cargo build --locked --release

FROM debian:bookworm-slim
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=build /app/target/release/call-anything /usr/local/bin/
USER 65532:65532
ENTRYPOINT ["call-anything"]
