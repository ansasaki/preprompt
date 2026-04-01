#!/usr/bin/env bash
# preprompt PostToolUse Edit hook for Claude Code
#
# After Claude edits a cached .min file, this hook propagates the change
# back to the original source file and refreshes the cache.
#
# Install in .claude/settings.json or .claude/settings.local.json:
#   "hooks": { "PostToolUse": [{ "matcher": "Edit",
#     "hooks": [{ "type": "command",
#       "command": "/path/to/hooks/preprompt-post-edit-hook.sh" }] }] }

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

# Resolve to absolute path
ABS_PATH=$(realpath "$FILE_PATH" 2>/dev/null || echo "$FILE_PATH")

# Only act on files inside the preprompt cache
if [[ "$ABS_PATH" != *"/.preprompt/cache/files/"* ]]; then
    exit 0
fi

# --- Determine cache paths ---
CACHE_HASH=$(basename "$ABS_PATH" .min)
CACHE_DIR=$(dirname "$ABS_PATH")
ORIG_REF="$CACHE_DIR/${CACHE_HASH}.orig"
MAP_FILE="$CACHE_DIR/${CACHE_HASH}.map.json"
MINIFIED="$CACHE_DIR/${CACHE_HASH}.min"

# Look up original file path
if [ ! -f "$ORIG_REF" ]; then
    jq -n '{
        hookSpecificOutput: {
            hookEventName: "PostToolUse",
            additionalContext: "preprompt: edit applied to cache only — could not find original file reference. The .min file was updated but the original source was NOT changed."
        }
    }'
    exit 0
fi

ORIGINAL_PATH=$(cat "$ORIG_REF")

if [ ! -f "$ORIGINAL_PATH" ]; then
    jq -n --arg path "$ORIGINAL_PATH" '{
        hookSpecificOutput: {
            hookEventName: "PostToolUse",
            additionalContext: ("preprompt: original file not found: " + $path + ". The .min cache was updated but the original source was NOT changed.")
        }
    }'
    exit 0
fi

# --- Translate old_string to original coordinates ---

# Fast path: check if old_string exists verbatim in the original
if grep -qF -- "$OLD_STRING" "$ORIGINAL_PATH" 2>/dev/null; then
    TRANSLATED_OLD="$OLD_STRING"
else
    # Slow path: use preprompt translate-edit
    if [ ! -f "$MAP_FILE" ]; then
        jq -n '{
            hookSpecificOutput: {
                hookEventName: "PostToolUse",
                additionalContext: "preprompt: edit applied to .min cache but could not translate to original (no symbol map). Please re-read the original file and retry, or use the preprompt MCP apply_edits tool."
            }
        }'
        exit 0
    fi

    # The .min file on disk is post-edit (Edit already modified it).
    # The symbol map still references pre-edit positions.
    # Re-minify the original (which hasn't been edited yet) to reconstruct
    # the pre-edit minified content for translation lookup.
    TEMP_DIR=$(mktemp -d)
    trap 'rm -rf "$TEMP_DIR"' EXIT

    if ! preprompt minify "$ORIGINAL_PATH" > "$TEMP_DIR/pre-edit.min" 2>/dev/null; then
        jq -n '{
            hookSpecificOutput: {
                hookEventName: "PostToolUse",
                additionalContext: "preprompt: could not re-minify original for translation. Please re-read the original file and retry the edit, or use the preprompt MCP apply_edits tool."
            }
        }'
        exit 0
    fi

    RESULT=$(echo "$OLD_STRING" | preprompt translate-edit \
        --original "$ORIGINAL_PATH" \
        --minified "$TEMP_DIR/pre-edit.min" \
        --map "$MAP_FILE" 2>/dev/null) || true

    if [ -z "$RESULT" ]; then
        jq -n '{
            hookSpecificOutput: {
                hookEventName: "PostToolUse",
                additionalContext: "preprompt: edit translation failed. The .min cache was updated but the original was NOT. Please re-read the original file and retry the edit, or use the preprompt MCP apply_edits tool."
            }
        }'
        exit 0
    fi

    TRANSLATED_OLD=$(echo "$RESULT" | jq -r '.old_string // empty')

    if [ -z "$TRANSLATED_OLD" ]; then
        jq -n '{
            hookSpecificOutput: {
                hookEventName: "PostToolUse",
                additionalContext: "preprompt: edit translation returned empty result. The .min cache was updated but the original was NOT. Please re-read the original file and retry, or use the preprompt MCP apply_edits tool."
            }
        }'
        exit 0
    fi
fi

# --- Apply the edit to the original file ---
# Use Python for reliable multi-line literal string substitution
# (avoids regex escaping issues with sed/awk)

if [ -z "${TEMP_DIR:-}" ]; then
    TEMP_DIR=$(mktemp -d)
    trap 'rm -rf "$TEMP_DIR"' EXIT
fi

printf '%s' "$TRANSLATED_OLD" > "$TEMP_DIR/old.txt"
printf '%s' "$NEW_STRING" > "$TEMP_DIR/new.txt"

if ! python3 -c "
import sys
with open(sys.argv[1], 'r') as f:
    content = f.read()
with open(sys.argv[2], 'r') as f:
    old = f.read()
with open(sys.argv[3], 'r') as f:
    new = f.read()
if old not in content:
    sys.exit(1)
content = content.replace(old, new, 1)
with open(sys.argv[1], 'w') as f:
    f.write(content)
" "$ORIGINAL_PATH" "$TEMP_DIR/old.txt" "$TEMP_DIR/new.txt" 2>/dev/null; then
    jq -n '{
        hookSpecificOutput: {
            hookEventName: "PostToolUse",
            additionalContext: "preprompt: translated old_string not found in original file — could not apply edit. The .min cache was updated but the original was NOT. Please re-read the original file and retry."
        }
    }'
    exit 0
fi

# --- Refresh the cache ---
if ! preprompt minify --map "$MAP_FILE" "$ORIGINAL_PATH" > "$MINIFIED" 2>/dev/null; then
    # Re-minification failed — remove stale cache so next read triggers fresh minify
    rm -f "$MINIFIED" "$MAP_FILE"
    jq -n --arg path "$ORIGINAL_PATH" '{
        hookSpecificOutput: {
            hookEventName: "PostToolUse",
            additionalContext: ("preprompt: edit applied to " + $path + " successfully, but cache refresh failed. Next read will re-minify.")
        }
    }'
    exit 0
fi

# Success
jq -n --arg path "$ORIGINAL_PATH" '{
    hookSpecificOutput: {
        hookEventName: "PostToolUse",
        additionalContext: ("preprompt: edit successfully applied to " + $path + " (cache refreshed)")
    }
}'
exit 0
