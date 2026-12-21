# The web app: the Vue SPA with the documentation site mounted inside it.
# Build context is the repository root:
#   docker build -f deploy/web/Dockerfile -t kano-proxy-web:<version> .
FROM node:22-bookworm-slim AS build
RUN corepack enable
WORKDIR /src
COPY apps/web ./apps/web
COPY apps/docs ./apps/docs
# The public site switch and the operator it names (docs/public-pages.md), from
# the root .env through the compose file. Each becomes its VITE_ variable only
# when non-empty, so an unset argument never overrides a value committed in
# apps/web/.env.production. Values may hold spaces, parentheses and non-ASCII
# characters, so they are only ever expanded inside double quotes.
# That file commits a contact address, the official instance's, which would
# satisfy the build's own check: with the public site on, the image therefore
# stops unless CONTACT_EMAIL is set, so the legal pages never name that address
# for another operator.
ARG PUBLIC_SITE=""
ARG OPERATOR_BRAND=""
ARG OPERATOR_LEGAL_NAME=""
ARG CONTACT_EMAIL=""
RUN if [ "$PUBLIC_SITE" = "true" ] && [ -z "$CONTACT_EMAIL" ]; then echo "CONTACT_EMAIL is required with PUBLIC_SITE=true" >&2; exit 1; fi \
 && cd apps/web && pnpm install --frozen-lockfile \
 && if [ -n "$PUBLIC_SITE" ]; then export VITE_PUBLIC_SITE="$PUBLIC_SITE"; fi \
 && if [ -n "$OPERATOR_BRAND" ]; then export VITE_OPERATOR_BRAND="$OPERATOR_BRAND"; fi \
 && if [ -n "$OPERATOR_LEGAL_NAME" ]; then export VITE_OPERATOR_LEGAL_NAME="$OPERATOR_LEGAL_NAME"; fi \
 && if [ -n "$CONTACT_EMAIL" ]; then export VITE_CONTACT_EMAIL="$CONTACT_EMAIL"; fi \
 && pnpm build
RUN cd apps/docs && pnpm install --frozen-lockfile && pnpm build
# The documentation site is served at /docs/ from the same origin (docs/docs-site.md).
RUN cp -r apps/docs/.vitepress/dist apps/web/dist/docs

FROM nginx:alpine
COPY --from=build /src/apps/web/dist /usr/share/nginx/html
COPY deploy/web/nginx.conf /etc/nginx/conf.d/default.conf
COPY --chmod=755 deploy/web/public-origin.sh /docker-entrypoint.d/40-public-origin.sh
EXPOSE 80
HEALTHCHECK --interval=30s --timeout=5s --start-period=5s CMD wget -qO- http://127.0.0.1/index.html >/dev/null || exit 1
