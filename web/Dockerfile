# The website's images (docs/specs/web.md, "Containers"). Build context: the repo root,
# filtered by web/Dockerfile.dockerignore (only web/ gets in).
# Targets: `dev` (Node and the dependencies: type check, unit tests, build), `e2e`
# (Playwright's browsers and the dependencies: browser tests), `runtime` (nginx with the
# built site, the default).

# Node 22 on Debian bookworm, pinned by digest.
FROM node:22-bookworm-slim@sha256:e9f565d32859f0cbfb52125eafe8be39390f24dac302dc3cdf566e8ba3ab21ee AS dev
ENV npm_config_update_notifier=false npm_config_fund=false
WORKDIR /src/web
RUN chown node:node /src/web
# The node user (UID 1000) owns the project, so checks can write their temporary files.
USER node
COPY --chown=node:node web/package.json web/package-lock.json ./
RUN npm ci --ignore-scripts
COPY --chown=node:node web/ ./

FROM dev AS build
RUN npm run build

# Playwright 1.65.0 with its browsers, pinned by digest (the same version as package.json).
FROM mcr.microsoft.com/playwright:v1.65.0-noble@sha256:9beb546099e11f52d62e505537914870e01a67e0e6b00ae41da4775324e73dbe AS e2e
ENV npm_config_update_notifier=false npm_config_fund=false
WORKDIR /src/web
COPY web/package.json web/package-lock.json ./
RUN npm ci --ignore-scripts
COPY web/ ./

# nginx 1.29, unprivileged (listens on 8080, runs as nginx), pinned by digest. Serves the
# site and forwards /v1 to the Go server with the API key added (nginx/default.conf.template:
# the entrypoint fills in OBSERVE_WEB_UPSTREAM and OBSERVE_WEB_API_KEY).
FROM nginxinc/nginx-unprivileged:1.29-alpine@sha256:0c79d56aee561a1d81c63f00eee5fb5fe29279560cdc55e91425133104c7fbe6 AS runtime
COPY web/nginx/default.conf.template /etc/nginx/templates/default.conf.template
COPY --chmod=0755 web/nginx/05-require-api-key.sh /docker-entrypoint.d/05-require-api-key.sh
COPY --from=build /src/web/dist /usr/share/nginx/html
