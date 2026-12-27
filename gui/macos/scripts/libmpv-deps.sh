#!/usr/bin/env bash
# The installed Homebrew versions used by both libmpv cache keys.
set -euo pipefail

formulae=(ffmpeg libass libplacebo vulkan-loader molten-vk)
# Homebrew can succeed while emitting bare formula names for empty racks.
if ! deps=$(brew list --versions "${formulae[@]}") ||
   ! awk -v formulae="${formulae[*]}" '
     NF >= 2 { versioned[$1] = 1 }
     END {
       count = split(formulae, expected, " ")
       for (i = 1; i <= count; i++)
         if (!(expected[i] in versioned)) exit 1
     }
   ' <<< "$deps"; then
  echo "error: could not determine libmpv Homebrew dependency versions" >&2
  exit 1
fi
printf '%s\n' "$deps"
