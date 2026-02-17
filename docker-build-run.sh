docker build -f Dockerfile \
  --build-arg UID=$(id -u) \
  --build-arg GID=$(id -g) \
  -t bevy-scripted-render:latest .

docker run --gpus all  \
  -e NVIDIA_DRIVER_CAPABILITIES=compute,utility,graphics,display \
  -e WGPU_BACKEND=vulkan \
  -v $(pwd):/workspace/ \
  -it \
  --rm bevy-scripted-render:latest \
  /bin/bash

