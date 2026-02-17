#FROM rust:latest
FROM nvidia/cuda:12.2.2-devel-ubuntu22.04

ARG TZ
ENV TZ="$TZ"

USER root

RUN apt-get update && apt-get install -y --no-install-recommends \
  less \
  git \
  procps \
  sudo \
  fzf \
  zsh \
  man-db \
  wget \
  unzip \
  gnupg2 \
  curl \
  gh \
  iptables \
  ipset \
  iproute2 \
  dnsutils \
  aggregate \
  jq \
  nano \
  vim \
  && apt-get clean && rm -rf /var/lib/apt/lists/*

ENV SHELL=/bin/bash

ENV USERNAME=user1
ARG UID=1000
ARG GID=1000

RUN groupadd -g $GID $USERNAME && \
    useradd -m -s /bin/bash -u $UID -g $GID $USERNAME && \
    usermod -aG sudo $USERNAME && \
    echo '%sudo ALL=(ALL) NOPASSWD:ALL' >> /etc/sudoers

# Persist bash history.
RUN SNIPPET="export PROMPT_COMMAND='history -a' && export HISTFILE=/commandhistory/.bash_history" \
  && mkdir /commandhistory \
  && touch /commandhistory/.bash_history \
  && chown -R $USERNAME /commandhistory

# Set `DEVCONTAINER` environment variable to help with orientation
ENV DEVCONTAINER=true

# Create workspace and config directories and set permissions
RUN mkdir -p /workspace /home/$USERNAME/.claude && \
  chown -R $USERNAME:$USERNAME /workspace /home/$USERNAME/.claude


WORKDIR /workspace

# Set the default editor and visual
ENV EDITOR=vim
ENV VISUAL=vim

# Install Rust
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | \
  bash -s -- -y --default-toolchain stable --profile default
ENV PATH="/root/.cargo/bin:${PATH}"
ENV RUSTUP_HOME="/root/.rustup"
ENV CARGO_HOME="/root/.cargo"

# Copy Rust toolchain to node user's home directory
RUN mkdir -p /home/$USERNAME/.cargo /home/$USERNAME/.rustup && \
    cp -r /root/.cargo/* /home/$USERNAME/.cargo/ && \
    cp -r /root/.rustup/* /home/$USERNAME/.rustup/ && \
    chown -R $USERNAME:$USERNAME /home/$USERNAME/.cargo /home/$USERNAME/.rustup

# Set Rust environment for node user
ENV PATH="/home/$USERNAME/.cargo/bin:$PATH"
ENV RUSTUP_HOME="/home/$USERNAME/.rustup"
ENV CARGO_HOME="/home/$USERNAME/.cargo"

USER $USERNAME


# Install Claude
RUN curl -fsSL https://claude.ai/install.sh | bash
RUN echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.bashrc
