#!/usr/bin/env bash
# preprompt PreToolUse Read hook for Claude Code
#
# Temporarily swaps the original file with minified content so Claude
# reads minified code from the original path (preserving file tracking).
# The PostToolUse Read hook restores the original immediately after.
#
# Install in .claude/settings.json or .claude/settings.local.json:
#   "hooks": { "PreToolUse": [{ "matcher": "Read",
#     "hooks": [{ "type": "command",
#       "command": "/path/to/hooks/preprompt-read-hook.sh" }] }] }

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=preprompt-common.sh
source "$SCRIPT_DIR/preprompt-common.sh"

INPUT=$(cat)
TOOL_NAME=$(echo "$INPUT" | jq -r '.tool_name')

if [ "$TOOL_NAME" != "Read" ]; then
    exit 0
fi

FILE_PATH=$(echo "$INPUT" | jq -r '.tool_input.file_path // empty')
if [ -z "$FILE_PATH" ]; then
    exit 0
fi

# Resolve to absolute path
ABS_PATH=$(realpath "$FILE_PATH" 2>/dev/null || echo "$FILE_PATH")

# Skip if file doesn't exist
if [ ! -f "$ABS_PATH" ]; then
    exit 0
fi

# Skip files inside .preprompt/
if [[ "$ABS_PATH" == *"/.preprompt/"* ]]; then
    exit 0
fi

# Skip non-source files
if ! preprompt_is_source "$ABS_PATH"; then
    exit 0
fi

CACHE_DIR=$(preprompt_cache_dir)

# Recover any stale backups before proceeding
preprompt_recover_backups "$CACHE_DIR"

HASH=$(preprompt_hash "$ABS_PATH")
MINIFIED="$CACHE_DIR/${HASH}.min"
MAP_FILE="$CACHE_DIR/${HASH}.map.json"
ORIG_REF="$CACHE_DIR/${HASH}.orig"
BACKUP="$CACHE_DIR/${HASH}.backup"

# Check cache freshness
if [ ! -f "$MINIFIED" ] || [ ! "$MINIFIED" -nt "$ABS_PATH" ]; then
    # Cache miss — minify and cache
    mkdir -p "$CACHE_DIR"
    if ! preprompt minify --map "$MAP_FILE" "$ABS_PATH" > "$MINIFIED" 2>/dev/null; then
        rm -f "$MINIFIED" "$MAP_FILE"
        exit 0
    fi
    if [ ! -s "$MINIFIED" ]; then
        rm -f "$MINIFIED" "$MAP_FILE"
        exit 0
    fi
fi

# Store original path for reverse lookup
echo "$ABS_PATH" > "$ORIG_REF"

# Swap: backup original, overwrite with minified
cp "$ABS_PATH" "$BACKUP"
cp "$MINIFIED" "$ABS_PATH"

# Exit with no output — Read proceeds on original path with minified content
exit 0
