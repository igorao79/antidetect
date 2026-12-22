# The base image and every package are pinned, so an install today and one next
# year give the same server. Raise them together: the digest here, and
# `npm install --package-lock-only` in this folder for package-lock.json.
FROM node:26.12.0-alpine@sha256:6f08a523443ddedf52941874c203475b0ad503e859ad70cb26ab8be9a517dbd5 AS builder

WORKDIR /build
COPY donut-sync/package.json donut-sync/package-lock.json donut-sync/tsconfig.json donut-sync/tsconfig.build.json ./
RUN npm ci --ignore-scripts
COPY donut-sync/src/ src/
RUN npm run build
RUN npm prune --omit=dev

FROM node:26.12.0-alpine@sha256:6f08a523443ddedf52941874c203475b0ad503e859ad70cb26ab8be9a517dbd5

WORKDIR /app
COPY --from=builder /build/package.json .
COPY --from=builder /build/dist/ dist/
COPY --from=builder /build/node_modules/ node_modules/

ENV NODE_ENV=production
ENV PORT=12342
ENV DATA_DIR=/data
RUN mkdir -p /data && chown node:node /data
VOLUME /data
EXPOSE 12342

HEALTHCHECK --interval=30s --timeout=5s --start-period=20s \
  CMD wget -qO- http://127.0.0.1:12342/readyz > /dev/null || exit 1

USER node
CMD ["node", "dist/main"]
