# Build context: images/
FROM node:24-bookworm-slim AS node
FROM python:3.13-slim-bookworm
COPY --from=node /usr/local/bin/node /usr/local/bin/node
WORKDIR /opt/fluidbox
COPY perplexity-runner/requirements.txt ./
RUN apt-get update && apt-get install -y --no-install-recommends libstdc++6 \
    && rm -rf /var/lib/apt/lists/* \
    && pip install --no-cache-dir --only-binary=:all: --require-hashes -r requirements.txt
COPY runner-lib ./runner-lib
COPY perplexity-runner/index.mjs perplexity-runner/search.py ./perplexity-runner/
RUN useradd -m -u 10001 runner && install -d -o runner -g runner /workspace \
    && chmod 0755 runner-lib/entrypoint.sh && node --version
USER runner
WORKDIR /workspace
ENTRYPOINT ["/opt/fluidbox/runner-lib/entrypoint.sh","node","/opt/fluidbox/perplexity-runner/index.mjs"]
