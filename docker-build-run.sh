docker build -f Dockerfile -t bevy-scripted-render:latest .

docker run  \
  -v $(pwd):/workspace/ \
  -it \
  --rm bevy-scripted-render:latest \
  /bin/bash

