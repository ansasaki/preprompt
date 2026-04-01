#!/usr/bin/env bash
# preprompt PostToolUse Read hook for Claude Code
#
# Restores the original file after Claude has read the swapped-in
# minified content. Must run immediately after every Read completes.
#
# Install in .claude/settings.json or .claude/settings.local.json:
#   "hooks": { "PostToolUse": [{ "matcher": "Read",
#     "hooks": [{ "type": "command",
#       "command": "/path/to/hooks/preprompt-post-read-hook.sh" }] }] }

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

ABS_PATH=$(realpath "$FILE_PATH" 2>/dev/null || echo "$FILE_PATH")

CACHE_DIR=$(preprompt_cache_dir)
HASH=$(preprompt_hash "$ABS_PATH")
BACKUP="$CACHE_DIR/${HASH}.backup"

# Restore original from backup if it exists
if [ -f "$BACKUP" ]; then
    cp "$BACKUP" "$ABS_PATH"
    rm -f "$BACKUP"
fi

exit 0
