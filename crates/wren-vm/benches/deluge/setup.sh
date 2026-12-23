#!/bin/sh
# Tells Cargo where deluge-sdk is, in .cargo/sdk.toml: in $DELUGE_SDK, or else
# next to one of the directories that this is in.
set -eu
cd "$(dirname "$0")"

sdk=${DELUGE_SDK:-}
directory=$(pwd -P)
while [ -z "$sdk" ] && [ "$directory" != / ]; do
  directory=$(dirname "$directory")
  if [ -d "$directory/deluge-sdk/crates/deluge-sdk" ]; then
    sdk=$directory/deluge-sdk
  fi
done
if [ ! -d "$sdk/crates/deluge-sdk" ]; then
  echo "deluge-sdk not found. Set DELUGE_SDK to its path." >&2
  exit 1
fi

sdk=$(cd "$sdk" && pwd -P)
printf '[patch.crates-io]\ndeluge-sdk = { path = "%s/crates/deluge-sdk" }\n' "$sdk" > .cargo/sdk.toml
echo "using $sdk"
