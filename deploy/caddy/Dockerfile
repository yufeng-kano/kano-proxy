# TLS and routing. The configuration is baked in, like every other service here, so the
# checkout that built the image decides what runs; certificates and runtime state live in the
# mounted data/caddy. The ACME snippets sit next to the Caddyfile and ACME_CHALLENGE picks one.
# Build context is the repository root:
#   docker build -f deploy/caddy/Dockerfile -t kano-proxy-caddy:<version> .
FROM caddy:2-alpine
COPY deploy/caddy/Caddyfile /etc/caddy/Caddyfile
COPY deploy/caddy/acme /etc/caddy/acme
EXPOSE 80 443
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s CMD wget -qO- http://127.0.0.1:2019/config/ >/dev/null || exit 1
