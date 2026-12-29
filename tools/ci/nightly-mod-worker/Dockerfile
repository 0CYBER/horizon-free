FROM ubuntu:24.04
RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential ca-certificates clang git libasound2-dev libfontconfig1 \
    libudev-dev libvulkan1 libwayland-client0 libx11-xcb1 libxkbcommon-x11-0 \
    patchelf pkg-config python3 xz-utils \
    && rm -rf /var/lib/apt/lists/*

ARG WORKER_UID
ARG WORKER_GID
RUN install -d -o "$WORKER_UID" -g "$WORKER_GID" /work /work/home
COPY horizon-launcher /horizon-launcher
COPY tools /audit/tools
COPY research-lock.json /audit/research-lock.json
USER $WORKER_UID:$WORKER_GID
WORKDIR /audit
# No registry package runs while seeding the launcher home.
ENV HOME=/work/home HORIZON_HOME=/work/seed-game HORIZON_LAUNCHER_HOME=/work/launcher \
    XDG_DATA_HOME=/work/seed-data XDG_CONFIG_HOME=/work/seed-config \
    HORIZON_LAUNCHER_LOCATION_FILE=/work/seed-location.json \
    HORIZON_LAUNCHER_NO_SELF_UPDATE=1 HORIZON_NO_AUDIO=1
RUN /horizon-launcher rust install
# Fresh SDK signatures need current release keys even with a local mirror.
# Refresh the verified records once per workflow attempt, after the reusable compiler layer.
ARG RELEASE_REFRESH
RUN test -n "$RELEASE_REFRESH" && /horizon-launcher versions > /dev/null
