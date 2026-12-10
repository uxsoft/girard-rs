#!/bin/sh
# A slow build: about 150 seconds of steps.
i=0
while [ $i -lt 150 ]; do
  i=$((i + 1))
  echo "[$i/150] compiling unit_$i.c ... ok"
  sleep 1
done
echo "linking ..."
printf 'artifact-%s' "$(cat VERSION)" | sha256sum | sed 's/ .*//; s/^/sha256:/'
