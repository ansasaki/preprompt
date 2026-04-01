#!/usr/bin/env bash
# preprompt Edit hook for Claude Code
#
# Intercepts edits to files that were previously minified-read.
# Translates old_string from minified coordinates back to the original
# file, and redirects the edit to the original file.
#
# Install in .claude/settings.json:
#   "hooks": { "PreToolUse": [{ "matcher": "Edit",
#     "command": "/path/to/hooks/preprompt-edit-hook.sh" }] }

set -euo pipefail

INPUT=$(cat)
TOOL_NAME=$(echo "$INPUT" | jq -r '.tool_name')

if [ "$TOOL_NAME" != "Edit" ]; then
    exit 0
fi

FILE_PATH=$(echo "$INPUT" | jq -r '.tool_input.file_path // empty')
OLD_STRING=$(echo "$INPUT" | jq -r '.tool_input.old_string // empty')
NEW_STRING=$(echo "$INPUT" | jq -r '.tool_input.new_string // empty')

if [ -z "$FILE_PATH" ] || [ -z "$OLD_STRING" ]; then
    exit 0
fi

PROJECT_DIR="${CLAUDE_PROJECT_DIR:-.}"
CACHE_DIR="$PROJECT_DIR/.preprompt/cache/files"

# Resolve the original file path.
# If file_path points into the cache, look up the original.
ABS_PATH=$(realpath "$FILE_PATH" 2>/dev/null || echo "$FILE_PATH")

if [[ "$ABS_PATH" == *"/.preprompt/cache/files/"* ]]; then
    # Extract hash from the cache path (e.g., <hash>.min)
    CACHE_HASH=$(basename "$ABS_PATH" .min)
    ORIG_REF="$CACHE_DIR/${CACHE_HASH}.orig"
    if [ -f "$ORIG_REF" ]; then
        ABS_PATH=$(cat "$ORIG_REF")
    else
        # Can't find original — let the edit proceed (will likely fail naturally)
        exit 0
    fi
fi

# Compute hash from the original path
HASH=$(echo -n "$ABS_PATH" | sha256sum | cut -d' ' -f1)
MINIFIED="$CACHE_DIR/${HASH}.min"
MAP_FILE="$CACHE_DIR/${HASH}.map.json"

# If no cache for this file, it wasn't preprompt-managed — let edit proceed
if [ ! -f "$MINIFIED" ] || [ ! -f "$MAP_FILE" ]; then
    exit 0
fi

# Fast path: check if old_string already matches the original file
if grep -qF -- "$OLD_STRING" "$ABS_PATH" 2>/dev/null; then
    # old_string matches original directly — just redirect file_path
    jq -n --arg path "$ABS_PATH" --arg old "$OLD_STRING" --arg new "$NEW_STRING" '{
        hookSpecificOutput: {
            hookEventName: "PreToolUse",
            permissionDecision: "allow",
            updatedInput: { file_path: $path, old_string: $old, new_string: $new }
        }
    }'
    exit 0
fi

# Translation: use preprompt translate-edit to map old_string to original
RESULT=$(echo "$OLD_STRING" | preprompt translate-edit \
    --original "$ABS_PATH" \
    --minified "$MINIFIED" \
    --map "$MAP_FILE" 2>/dev/null) || true

if [ -n "$RESULT" ]; then
    TRANSLATED_OLD=$(echo "$RESULT" | jq -r '.old_string // empty')
    if [ -n "$TRANSLATED_OLD" ]; then
        jq -n --arg path "$ABS_PATH" --arg old "$TRANSLATED_OLD" --arg new "$NEW_STRING" '{
            hookSpecificOutput: {
                hookEventName: "PreToolUse",
                permissionDecision: "allow",
                updatedInput: { file_path: $path, old_string: $old, new_string: $new }
            }
        }'
        exit 0
    fi
fi

# Translation failed — block the edit and suggest alternatives
cat >&2 << 'FEEDBACK'
Edit translation failed: the old_string contains text from the minified
version that could not be mapped back to the original file. Please either:
1. Re-read the original file and retry the edit using the original content.
2. Use the preprompt MCP 'apply_edits' tool with symbol-level targeting.
FEEDBACK
exit 2
