#!/usr/bin/env bash
# What `cargo build --features vulkan` needs, on a GitHub runner: Vulkan's headers and the compiler
# for the graphics card's programs, from the Vulkan SDK. Ubuntu 22.04's own are too old.
set -euo pipefail
version=1.4.328.1
if [ "${OS:-}" = Windows_NT ]; then
    system=windows file=vulkansdk-windows-X64-$version.exe sum=a8675df6d538079c2a719a9373994948091db785b48f142e024254e76348d16c
else
    system=linux file=vulkansdk-linux-x86_64-$version.tar.xz sum=241e75b56c91c0d210ed07a7c638ec05a3e5b0e4c66ba9f0ba0f102d823ad6bf
fi
folder=$(mktemp -d)
curl -fsSL --retry 3 -o "$folder/$file" "https://sdk.lunarg.com/sdk/download/$version/$system/$file"
echo "$sum  $folder/$file" | sha256sum -c -
if [ $system = windows ]; then
    sdk=C:/VulkanSDK/$version
    "$folder/$file" --root "$sdk" --accept-licenses --default-answer --confirm-command install
else
    tar -xJf "$folder/$file" -C "$folder"
    sdk=$folder/$version/x86_64
    echo "LIBRARY_PATH=$sdk/lib" >>"$GITHUB_ENV"
fi
echo "VULKAN_SDK=$sdk" >>"$GITHUB_ENV"
echo "$sdk/$([ $system = windows ] && echo Bin || echo bin)" >>"$GITHUB_PATH"
