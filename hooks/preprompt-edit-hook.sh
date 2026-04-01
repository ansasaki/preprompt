#!/usr/bin/env bash
# preprompt PreToolUse Edit/Write hook for Claude Code
#
# For Edit: translates old_string from minified coordinates to original
# coordinates before the Edit executes on the original file.
# For Write: blocks full-file writes on minified-read files (the content
# would be based on minified version and would lose original comments).
#
# Install in .claude/settings.json or .claude/settings.local.json:
#   "hooks": { "PreToolUse": [
#     { "matcher": "Edit", "hooks": [{ "type": "command",
#       "command": "/path/to/hooks/preprompt-edit-hook.sh" }] },
#     { "matcher": "Write", "hooks": [{ "type": "command",
#       "command": "/path/to/hooks/preprompt-edit-hook.sh" }] }
#   ] }

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=preprompt-common.sh
source "$SCRIPT_DIR/preprompt-common.sh"

INPUT=$(cat)
TOOL_NAME=$(echo "$INPUT" | jq -r '.tool_name')

# --- Write tool handling ---
if [ "$TOOL_NAME" = "Write" ]; then
    FILE_PATH=$(echo "$INPUT" | jq -r '.tool_input.file_path // empty')
    if [ -z "$FILE_PATH" ]; then
        exit 0
    fi
    ABS_PATH=$(realpath "$FILE_PATH" 2>/dev/null || echo "$FILE_PATH")
    CACHE_DIR=$(preprompt_cache_dir)
    HASH=$(preprompt_hash "$ABS_PATH")

    # If this file was previously minified-read, block the Write
    if [ -f "$CACHE_DIR/${HASH}.min" ]; then
        jq -n '{
            hookSpecificOutput: {
                hookEventName: "PreToolUse",
                permissionDecision: "deny",
                permissionDecisionReason: "This file was read with minified content by preprompt. Use Edit with old_string/new_string instead of Write, so the changes can be translated correctly to the original file."
            }
        }'
        exit 0
    fi
    # Not a minified file — let Write proceed
    exit 0
fi

# --- Edit tool handling ---
if [ "$TOOL_NAME" != "Edit" ]; then
    exit 0
fi

FILE_PATH=$(echo "$INPUT" | jq -r '.tool_input.file_path // empty')
OLD_STRING=$(echo "$INPUT" | jq -r '.tool_input.old_string // empty')
NEW_STRING=$(echo "$INPUT" | jq -r '.tool_input.new_string // empty')

if [ -z "$FILE_PATH" ] || [ -z "$OLD_STRING" ]; then
    exit 0
fi

ABS_PATH=$(realpath "$FILE_PATH" 2>/dev/null || echo "$FILE_PATH")
CACHE_DIR=$(preprompt_cache_dir)

# Recover any stale backups
preprompt_recover_backups "$CACHE_DIR"

HASH=$(preprompt_hash "$ABS_PATH")
MINIFIED="$CACHE_DIR/${HASH}.min"
MAP_FILE="$CACHE_DIR/${HASH}.map.json"

# If no cache entry, this file was never minified — let Edit proceed
if [ ! -f "$MINIFIED" ]; then
    exit 0
fi

# Fast path: old_string exists verbatim in the original — no translation needed
if grep -qF -- "$OLD_STRING" "$ABS_PATH" 2>/dev/null; then
    exit 0
fi

# Slow path: translate old_string from minified to original coordinates
if [ ! -f "$MAP_FILE" ]; then
    # No symbol map — can't translate, block the edit
    cat >&2 << 'FEEDBACK'
preprompt: Cannot translate edit — no symbol map available.
Please re-read the original file and retry, or use the preprompt MCP apply_edits tool.
FEEDBACK
    exit 2
fi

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

# Translation failed — block the edit
cat >&2 << 'FEEDBACK'
preprompt: Edit translation failed — the old_string from the minified version
could not be mapped back to the original file. Please either:
1. Re-read the original file and retry the edit using the original content.
2. Use the preprompt MCP 'apply_edits' tool with symbol-level targeting.
FEEDBACK
exit 2
