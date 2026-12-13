# Synthetic local failure injection for tests/workspace. Never a release image.
ARG BASE=fluidbox-workspaced:dev
FROM ${BASE}
USER 0
RUN mv /usr/local/bin/workspaced /usr/local/bin/real-worker
COPY --chmod=755 fault-worker.sh /usr/local/bin/workspaced
USER 10001:10001
