# SPDX-License-Identifier: Apache-2.0
FROM node:24-slim AS build
WORKDIR /app
COPY package.json package-lock.json ./
RUN npm ci --no-audit --no-fund
COPY . .
ENV NEXT_TELEMETRY_DISABLED=1
RUN npm run typecheck && npm run build

FROM node:24-slim AS app
WORKDIR /app
ENV NODE_ENV=production NEXT_TELEMETRY_DISABLED=1
COPY --from=build --chown=1000:1000 /app /app
USER 1000
CMD ["npm", "start"]

FROM node:24-slim AS test
WORKDIR /app
COPY test test
USER 1000
CMD ["node", "--test", "test/shop.test.ts"]
