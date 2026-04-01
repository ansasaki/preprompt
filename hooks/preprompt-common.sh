#!/usr/bin/env bash
# Shared functions for preprompt Claude Code hooks.
# Source this file from hook scripts: source "$(dirname "$0")/preprompt-common.sh"

# Supported source file extensions
PREPROMPT_EXTENSIONS="py|pyi|js|mjs|cjs|jsx|ts|mts|cts|tsx|rs|go"

# Determine the cache directory for preprompt artifacts.
preprompt_cache_dir() {
    local project_dir="${CLAUDE_PROJECT_DIR:-.}"
    echo "$project_dir/.preprompt/cache/files"
}

# Compute a SHA-256 hash of the given string (used as cache key).
preprompt_hash() {
    echo -n "$1" | sha256sum | cut -d' ' -f1
}

# Check if a file path has a supported source extension.
preprompt_is_source() {
    local ext="${1##*.}"
    echo "$ext" | grep -qE "^($PREPROMPT_EXTENSIONS)$"
}

# Recover any stale backups from interrupted swap operations.
# A .backup file indicates that the original was overwritten with minified
# content but never restored (e.g., Claude Code was killed mid-Read).
preprompt_recover_backups() {
    local cache_dir="$1"
    [ -d "$cache_dir" ] || return 0
    local found_any=false
    for backup in "$cache_dir"/*.backup; do
        [ -f "$backup" ] || continue
        found_any=true
        local hash
        hash=$(basename "$backup" .backup)
        local orig_ref="$cache_dir/${hash}.orig"
        if [ -f "$orig_ref" ]; then
            local original_path
            original_path=$(cat "$orig_ref")
            if [ -f "$original_path" ]; then
                cp "$backup" "$original_path"
            fi
        fi
        rm -f "$backup"
    done
    if $found_any; then
        return 0
    fi
}
