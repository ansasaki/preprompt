# Claude Code Hooks: Lessons Learned

This document records our attempts to integrate preprompt with Claude Code via hooks, the three distinct approaches we tried, and why each one failed. The conclusion is that **Claude Code's file integrity checks make hook-based read interception fundamentally incompatible with subsequent file editing.**

## Goal

Automatically reduce token consumption by intercepting Claude Code's file reads, serving minified content instead of the original, and then transparently handling edits back to the original files.

The ideal flow:
1. Claude reads `src/auth.py` → hook serves minified version (fewer tokens)
2. Claude edits `src/auth.py` → hook translates the edit back to the original

## Claude Code's File Integrity Guards

Claude Code enforces three file integrity guards on write operations (Edit, Write, Update):

| Guard | What it checks | Error message |
|---|---|---|
| **Path tracking** | Was this exact file path previously read? | "File has not been read yet. Read it first before writing to it." |
| **Content checksum** | Does the file on disk still match what was read? | "File has been modified since read, either by the user or by a linter. Read it again before attempting to write it." |
| **Read recency** | Was the file read recently enough in the conversation? | "Unchanged since last read" (soft — allows re-read) |

These guards protect users from blind edits, stale edits, and accidental overwrites. They are enforced internally by Claude Code before any hook has a chance to intervene on write operations.

## Hook API Capabilities and Limitations

Claude Code hooks can:
- **PreToolUse**: Modify tool input via `updatedInput`, allow/deny/ask via `permissionDecision`, add text via `additionalContext`
- **PostToolUse**: Add text via `additionalContext`, block the result via `decision: "block"`, modify MCP tool output via `updatedMCPToolOutput` (MCP tools only)

Claude Code hooks **cannot**:
- Return custom content as a built-in tool's result (Read, Edit, Write)
- Modify the output of built-in tools (only MCP tools via `updatedMCPToolOutput`)
- Influence the internal file-read tracking or content checksum mechanism
- Inject content that Claude Code treats as a proper file read

## Approach 1: Path Redirect

**Mechanism**: PreToolUse Read hook returns `updatedInput.file_path` pointing to a cached `.min` file. Claude reads the minified content from the `.min` path. A PreToolUse Edit hook intercepts edits and redirects them back to the original file with translated `old_string`.

**Implementation**:
```
PreToolUse Read:
  Read("src/auth.py") → updatedInput: { file_path: ".preprompt/cache/{hash}.min" }
  Claude reads .min file, records .min path as "read"

PreToolUse Edit:
  Edit("src/auth.py", old_string, new_string)
  → translate old_string, redirect to original
```

**Why it failed**: The **path tracking guard** blocks the edit. Claude Code records the `.min` path as the file that was read. When the Edit hook redirects back to the original path (`src/auth.py`), Claude Code checks: "was `src/auth.py` read?" → No → **"File has not been read yet."**

The Edit hook's `updatedInput` never gets a chance to apply because the path tracking guard fires first, before the hook's output is processed.

**Key insight**: `updatedInput.file_path` in a Read hook changes which file Claude Code *actually* reads, including for tracking purposes. The redirect is not transparent — it changes the tracked path.

## Approach 2: PostToolUse Edit Propagation

**Mechanism**: Keep the Read redirect (Approach 1). Instead of a PreToolUse Edit hook, use a PostToolUse Edit hook. Let Claude edit the `.min` file directly (path tracking passes since `.min` was read), then propagate the change to the original file in PostToolUse.

**Implementation**:
```
PreToolUse Read:
  Read("src/auth.py") → updatedInput: { file_path: ".preprompt/cache/{hash}.min" }

(Claude edits the .min file — guard passes since .min was read)

PostToolUse Edit:
  Detect edit was on .min file
  → translate old_string, apply to original, refresh cache
```

**Why it failed**: Claude doesn't know about the redirect. From Claude's perspective, it read `src/auth.py` — the hook is transparent to the AI. So Claude always targets `src/auth.py` for edits, never the `.min` path. The same **path tracking guard** fires: `src/auth.py` was never read (the `.min` file was).

We also observed Claude using an `Update` tool (not documented, possibly internal) and `Write`, both of which have the same path tracking guard.

**Key insight**: The hook redirect is transparent to the AI model but not to Claude Code's infrastructure. Claude (the model) thinks it read the original path. Claude Code (the harness) knows it read the `.min` path. This mismatch is unfixable from hook-land.

## Approach 3: In-Place File Swap

**Mechanism**: Instead of redirecting the path, temporarily overwrite the original file with minified content. Claude reads the original path (preserving path tracking). A PostToolUse Read hook restores the original immediately after the read completes. A PreToolUse Edit hook translates `old_string` from minified to original coordinates.

**Implementation**:
```
PreToolUse Read:
  cp src/auth.py .preprompt/cache/{hash}.backup     # backup original
  cp .preprompt/cache/{hash}.min src/auth.py         # overwrite with minified
  (no updatedInput — Read proceeds on original path)
  Claude reads minified content from original path

PostToolUse Read:
  cp .preprompt/cache/{hash}.backup src/auth.py      # restore original
  rm .preprompt/cache/{hash}.backup

PreToolUse Edit:
  old_string is from minified content, file on disk is original
  → translate old_string via symbol map
  → updatedInput with translated old_string
```

This approach included a self-healing backup protocol: every hook invocation scanned for stale `.backup` files and restored them, handling the case where Claude Code is killed mid-swap.

**Why it failed**: The **content checksum guard** blocks the edit. Claude Code checksums the file content after reading it. The PostToolUse Read hook restores the original file (different content from the minified version Claude read). When Claude tries to edit, Claude Code compares the file on disk against its checksum: content has changed → **"File has been modified since read."**

**Key insight**: Claude Code compares file content between read and write operations. Any change to the file between these operations — even a deliberate restoration — triggers the checksum guard. The swap window between PreToolUse Read (overwrite) and PostToolUse Read (restore) is invisible to Claude, but the restore itself is detectable.

### What if we don't restore?

If we leave the minified content on disk (skip the PostToolUse restore), the checksum would match and Edit would proceed. But then:
- The original file is destroyed (replaced with minified content on disk)
- Claude's edits would modify the minified file on disk
- We'd need to reconstruct the original from the edited minified version, which is lossy (compressed comments can't be recovered)
- Other tools, git, IDEs, etc. would see the minified content

This is clearly unacceptable.

## Summary of Guard Interactions

```
Approach 1: Path Redirect
  Read → redirect to .min       ✓ (reads .min)
  Edit → redirect to original   ✗ Path tracking: "original was never read"

Approach 2: PostToolUse Edit
  Read → redirect to .min       ✓ (reads .min)
  Claude targets original path  ✗ Path tracking: "original was never read"

Approach 3: In-Place Swap
  Read → swap, read original    ✓ (reads original path, tracking OK)
  PostToolUse → restore         ✓ (original restored)
  Edit → original path          ✗ Content checksum: "file modified since read"
```

Every approach is blocked by a different guard, and these guards are enforced internally by Claude Code before hooks can intervene.

## The Fundamental Problem

Claude Code's hook API allows modifying tool **inputs** but not tool **outputs** for built-in tools. There is no way to:

1. Make Claude read file A but have Claude Code track it as file B
2. Return custom content from a Read without modifying the actual file
3. Bypass or update the content checksum that Claude Code stores after reading

The hook system is designed for access control (allow/deny), input transformation (changing parameters), and context injection (adding text). It is **not designed for content interception** — replacing what a tool returns while maintaining the tool's internal invariants.

## Recommendation

Use the **MCP server integration** instead of hooks. The MCP tools (`minify`, `context`, `context_files`, `apply_edits`) provide the same token reduction benefits without fighting Claude Code's file integrity system:

- Claude calls `context_files` to get compressed context (explicit, not intercepted)
- Claude edits original files directly via the normal Edit tool (no translation needed)
- The MCP `apply_edits` tool handles symbol-level edits when needed

The MCP approach is transparent, reliable, and works with Claude Code's guards rather than against them.

## Possible Future Solutions

If Claude Code's hook API evolves, these features would enable hook-based read interception:

1. **Content replacement in PreToolUse**: A field like `updatedOutput` or `replacementContent` that lets a hook return custom content as the Read result while preserving the original path for tracking.
2. **Virtual file tracking**: Allow `updatedInput.file_path` to change the actual file read while keeping the *original* path for tracking and checksum purposes (e.g., a `trackAs` field).
3. **Checksum override in PostToolUse**: Allow a PostToolUse hook to update Claude Code's stored checksum after a legitimate file modification.

Any of these would make the transparent minification-on-read pattern viable.

## Timeline

- **2026-04-01**: Initial implementation with path redirect (Approach 1). Discovered path tracking guard.
- **2026-04-01**: Attempted PostToolUse Edit propagation (Approach 2). Discovered Claude targets original path.
- **2026-04-01**: Implemented in-place swap with self-healing backups (Approach 3). Discovered content checksum guard.
- **2026-04-01**: Concluded hook-based interception is not feasible. Removed hooks, documented lessons learned.
