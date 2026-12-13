#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
exec python3 ../MistKit/scripts/distribute.py package MistHub "$@"
