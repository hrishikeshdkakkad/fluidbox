# Build context: images/
FROM node:24-bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
        git ripgrep curl ca-certificates python3 python3-venv build-essential \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /opt/fluidbox-runner
COPY pi-runner/runner/package*.json ./
RUN npm ci --omit=dev --ignore-scripts && npm cache clean --force
COPY runner-lib ./runner-lib
COPY pi-runner/runner/*.mjs ./pi-runner/runner/
COPY sandbox-runner/runner/servers ./servers
RUN useradd -m -u 10001 runner && install -d -o runner -g runner /workspace \
    && chmod 0755 runner-lib/entrypoint.sh
USER runner
ENV PI_OFFLINE=1
WORKDIR /workspace
ENTRYPOINT ["/opt/fluidbox-runner/runner-lib/entrypoint.sh","node","/opt/fluidbox-runner/pi-runner/runner/index.mjs"]
