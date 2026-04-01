#!/usr/bin/env bash
# preprompt Read hook for Claude Code
#
# Intercepts file reads, minifies source files, caches the result and
# symbol map, and redirects Claude to read the minified version.
#
# Install in .claude/settings.json:
#   "hooks": { "PreToolUse": [{ "matcher": "Read",
#     "command": "/path/to/hooks/preprompt-read-hook.sh" }] }

set -euo pipefail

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

# Skip if file doesn't exist (let Read handle the error)
if [ ! -f "$ABS_PATH" ]; then
    exit 0
fi

# Determine cache directory
PROJECT_DIR="${CLAUDE_PROJECT_DIR:-.}"
CACHE_DIR="$PROJECT_DIR/.preprompt/cache/files"

# Compute cache key from absolute path
HASH=$(echo -n "$ABS_PATH" | sha256sum | cut -d' ' -f1)
MINIFIED="$CACHE_DIR/${HASH}.min"
MAP_FILE="$CACHE_DIR/${HASH}.map.json"
ORIG_REF="$CACHE_DIR/${HASH}.orig"

# Check cache freshness: if minified file exists and is newer than original
if [ -f "$MINIFIED" ] && [ "$MINIFIED" -nt "$ABS_PATH" ]; then
    # Cache hit — redirect Read to the minified file
    jq -n --arg path "$MINIFIED" '{
        hookSpecificOutput: {
            hookEventName: "PreToolUse",
            permissionDecision: "allow",
            updatedInput: { file_path: $path }
        }
    }'
    exit 0
fi

# Cache miss — minify and cache
mkdir -p "$CACHE_DIR"

# Run preprompt minify with symbol map generation
if ! preprompt minify --map "$MAP_FILE" "$ABS_PATH" > "$MINIFIED" 2>/dev/null; then
    # Minification failed — let Claude read the original
    rm -f "$MINIFIED" "$MAP_FILE" "$ORIG_REF"
    exit 0
fi

# Check that minified file is non-empty
if [ ! -s "$MINIFIED" ]; then
    rm -f "$MINIFIED" "$MAP_FILE" "$ORIG_REF"
    exit 0
fi

# Store the original path for reverse lookup by the Edit hook
echo "$ABS_PATH" > "$ORIG_REF"

# Redirect Read to the minified file
jq -n --arg path "$MINIFIED" '{
    hookSpecificOutput: {
        hookEventName: "PreToolUse",
        permissionDecision: "allow",
        updatedInput: { file_path: $path }
    }
}'
exit 0
