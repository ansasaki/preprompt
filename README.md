# preprompt

A token-reducing preprocessor for AI code assistant prompts. Uses tree-sitter AST parsing to intelligently compress code context while preserving semantic meaning — and a reverse-mapping system to apply edits back to original files.

## Why

Code assistant tools charge per token. The largest cost driver is code context — full files sent when only a few functions matter, verbose docstrings, license headers, and redundant comments. preprompt strips the noise and keeps the signal.

But there's a catch: if the AI sees minified code, its edits reference the minified version, not the original files. preprompt solves this with **symbol maps** — a mapping from minified positions back to original file locations — and an `apply` subcommand that uses the map to apply edits to the original source.

## What it does

| Content | Action |
|---|---|
| License/copyright headers | Removed |
| API docs / docstrings | Compressed to 1-line summary (keeps returns/raises info) |
| Intent comments (`// because...`, `// workaround...`) | Kept verbatim |
| Signal comments (`TODO`, `FIXME`, `HACK`, `SAFETY`) | Kept |
| Generic/redundant comments | Removed |
| Code and string literals | Fully preserved |
| Consecutive blank lines | Collapsed |

Typical savings: **30-40% byte reduction** (minify), **45-50% token reduction** (context extraction).

### Example

Before (128 tokens):
```python
# Copyright 2024 Acme Corp
# Licensed under MIT

def authenticate_user(username: str, password: str) -> Optional[User]:
    """
    Authenticate a user by their username and password.

    This function looks up the user in the database, verifies the
    password hash using bcrypt, and returns the User object if
    authentication is successful.

    Args:
        username: The username to authenticate.
        password: The plaintext password to verify.

    Returns:
        The authenticated User object, or None if authentication fails.

    Raises:
        DatabaseError: If the database connection fails.
    """
    # Look up user in database
    user = db.find_user(username)
    # We use bcrypt because it's resistant to timing attacks
    if bcrypt.verify(password, user.password_hash):
        return user
    return None
```

After (59 tokens, **54% reduction**):
```python
def authenticate_user(username: str, password: str) -> Optional[User]:
    # Authenticate a user by their username and password.. Returns The authenticated User object, or None if authentication fails.. Raises DatabaseError.
    user = db.find_user(username)
    # We use bcrypt because it's resistant to timing attacks
    if bcrypt.verify(password, user.password_hash):
        return user
    return None
```

## Supported languages

Python, JavaScript, TypeScript, TSX, Rust, Go

## Installation

```bash
cargo install --path .
```

## Usage

### Minify

Minify source files with AST-aware comment processing:

```bash
# Minify a single file (output to stdout)
preprompt minify src/auth.rs

# Minify multiple files
preprompt minify src/auth.rs src/middleware.rs

# Use glob patterns
preprompt minify "src/**/*.py"

# Show before/after byte and token statistics
preprompt minify --stats src/*.py

# Pipe mode (--lang required when reading from stdin)
cat file.go | preprompt minify --lang go
```

### Context extraction

Extract only the code relevant to a query, within a token budget:

```bash
# Extract context matching a query (default budget: 1000 tokens)
preprompt context --query "fix the auth bug" src/

# Use glob patterns
preprompt context --query "authentication" "src/**/*.py" "lib/**/*.py"

# Set a custom token budget
preprompt context --query "authentication" --budget 500 src/

# Set a byte budget (secondary limit)
preprompt context --query "authentication" --budget 500 --byte-budget 2000 src/

# Show extraction statistics
preprompt context --query "authentication" --budget 500 --stats src/
```

How it works:
1. Parses all source files and extracts top-level symbols (functions, classes, structs, etc.)
2. Scores each symbol by relevance to your query using keyword + stem matching
3. Includes symbols ranked by score until the token budget is reached
4. Automatically includes dependencies of relevant symbols
5. Applies minification to the output

This is the highest-impact feature — it can reduce a large codebase to just the relevant context, achieving **45-50% token savings**.

### Preview mode

Before retrieving full code, see a table of contents of available symbols with scores, sizes, and token counts:

```bash
preprompt context --query "authentication" --preview src/
```

Output (JSON):
```json
{
  "files": 12,
  "symbols_total": 47,
  "symbols_relevant": 8,
  "total_bytes": 24500,
  "total_tokens": 6200,
  "symbols": [
    {
      "file": "src/auth.py",
      "name": "authenticate_user",
      "kind": "function",
      "lines": [42, 68],
      "bytes": 420,
      "tokens": 105,
      "score": 0.95
    }
  ]
}
```

This lets you (or Claude) make informed budget decisions before requesting full code.

### Symbol maps and structural markers

When minifying or extracting context, you can generate a **symbol map** — a JSON sidecar that tracks where each symbol (function, class, struct, etc.) exists in both the original and minified code. You can also inject **structural markers** into the output so the AI knows exactly which original file and line range each symbol came from.

```bash
# Minify and write a symbol map
preprompt minify --map symbol-map.json src/auth.py

# Minify with structural markers in the output
preprompt minify --markers src/auth.py

# Both: markers in output + map written to file
preprompt minify --map symbol-map.json --markers src/auth.py

# Context extraction with map and markers
preprompt context --query "authentication" --map symbol-map.json --markers src/
```

With `--markers`, each symbol gets an annotation comment:

```python
// @preprompt src/auth.py:authenticate_user L42-68
def authenticate_user(username, password):
    # Auth user via username/password. Returns User|None. Raises DatabaseError.
    user = db.find_user(username)
    ...

// @preprompt src/auth.py:send_email L70-75
def send_email(to, subject, body):
    return mailer.send(to, subject, body)
```

The symbol map JSON looks like:

```json
{
  "version": 1,
  "files": [
    {
      "path": "src/auth.py",
      "original_bytes": 7812,
      "minified_bytes": 5189,
      "symbols": [
        {
          "name": "authenticate_user",
          "kind": "function",
          "original_lines": [42, 68],
          "original_bytes": [1205, 1847],
          "minified_lines": [28, 35],
          "minified_bytes": [803, 1102]
        }
      ]
    }
  ]
}
```

### Applying edits back to original files

The `apply` subcommand uses a symbol map to apply edits to the original source files. This closes the loop: minify code for the AI, get edits back, apply them to the original unmodified files.

```bash
# Apply edits using a symbol map
preprompt apply --map symbol-map.json --edits edits.json

# Preview what would change without writing files
preprompt apply --map symbol-map.json --edits edits.json --dry-run

# Read edits from stdin
cat edits.json | preprompt apply --map symbol-map.json
```

The edits JSON format supports four actions:

```json
{
  "edits": [
    {
      "file": "src/auth.py",
      "symbol": "authenticate_user",
      "action": "replace",
      "content": "def authenticate_user(username, password):\n    user = db.find_user(username)\n    if not verify_password(password, user.hash):\n        raise AuthError('invalid credentials')\n    return user\n"
    },
    {
      "file": "src/auth.py",
      "symbol": "authenticate_user",
      "action": "insert_after",
      "content": "\ndef verify_password(password, hash):\n    return bcrypt.verify(password, hash)\n"
    },
    {
      "file": "src/auth.py",
      "symbol": "send_email",
      "action": "delete",
      "content": ""
    }
  ]
}
```

| Action | Description |
|---|---|
| `replace` | Replace the entire symbol with `content` |
| `insert_before` | Insert `content` before the symbol |
| `insert_after` | Insert `content` after the symbol |
| `delete` | Remove the symbol entirely |

#### Full round-trip example

```bash
# 1. Minify code and generate a symbol map
preprompt minify --map map.json --markers src/auth.py > minified.py

# 2. Send minified.py to your AI assistant (it sees markers like
#    "// @preprompt src/auth.py:authenticate_user L42-68")

# 3. The AI produces edits referencing symbols by name.
#    Save the edits as JSON:
cat > edits.json << 'EOF'
{
  "edits": [
    {
      "file": "src/auth.py",
      "symbol": "authenticate_user",
      "action": "replace",
      "content": "def authenticate_user(username, password):\n    user = db.find_user(username)\n    if not verify_password(password, user.hash):\n        raise AuthError('invalid credentials')\n    return user\n"
    }
  ]
}
EOF

# 4. Preview the edits (dry run)
preprompt apply --map map.json --edits edits.json --dry-run

# 5. Apply the edits to the original file
preprompt apply --map map.json --edits edits.json
```

### Token accounting

Track cumulative token savings and cost estimates across invocations:

```bash
# Show cumulative stats (model from PREPROMPT_MODEL env or "sonnet")
preprompt stats

# Show with specific model pricing
preprompt stats --model opus

# Reset cumulative statistics
preprompt stats --reset
```

Sample output:
```
preprompt stats
===============

  Invocations:      15
  Original tokens:  45000
  Output tokens:    28000
  Tokens saved:     17000 (37.8%)

  Model:            sonnet
  Est. savings:     $0.0510
  First seen:       2026-04-01T10:00:00+00:00
  Last updated:     2026-04-01T14:30:00+00:00
```

Supported pricing models: `haiku` ($1/M), `sonnet` ($3/M, default), `opus` ($5/M), `opus4` ($15/M).

Set the model via environment variable for automatic detection:
```bash
export PREPROMPT_MODEL=opus
```

### Benchmarking

Measure reduction percentages and processing time across fixture files:

```bash
# Run benchmarks on built-in fixtures
preprompt bench

# Benchmark a custom directory
preprompt bench --dir path/to/code/

# Custom query and token budget for context extraction benchmarks
preprompt bench --query "authentication" --budget 500
```

Sample output:

```
preprompt benchmark
===================

Minify:
File                        Orig B    Min B      B %   Orig T    Min T      T %     Time
-----------------------------------------------------------------------------------------
sample.py                     7.6K     5.1K    33.6%     1581     1093    30.9%    2.0ms
sample.rs                     7.6K     5.3K    30.4%     1855     1294    30.2%    2.9ms
sample.ts                     7.3K     5.8K    20.3%     1852     1470    20.6%    3.1ms
sample.go                     4.6K     2.7K    40.1%     1239      850    31.4%    2.0ms
-----------------------------------------------------------------------------------------
TOTAL                        27.0K    18.9K    30.2%     6527     4707    27.9%
```

## Claude Code integration

### As an MCP server

preprompt ships a standalone MCP server binary (`preprompt-mcp`) that exposes three tools over JSON-RPC/stdio.

First, install the binary so it's in your PATH:

```bash
cargo install --path .
```

Then register the MCP server with Claude Code using the CLI:

```bash
# Register for all projects (user scope)
claude mcp add -s user -e PREPROMPT_MODEL=sonnet -- preprompt preprompt-mcp

# Or register for the current project only (local scope)
claude mcp add -e PREPROMPT_MODEL=sonnet -- preprompt preprompt-mcp

# Without environment variables
claude mcp add -s user -- preprompt preprompt-mcp
```

Note: the `--` before the server name is required when using `-e`, as the `-e` flag is variadic.

After adding, restart Claude Code. Verify with `/mcp` — you should see `preprompt` listed.

To manage the MCP server:
```bash
claude mcp list              # List registered MCP servers
claude mcp get preprompt     # Show preprompt config
claude mcp remove preprompt  # Remove
```

The `PREPROMPT_MODEL` environment variable sets the model for cost estimation in the `stats` tool. Supported values: `haiku`, `sonnet` (default), `opus`, `opus4`.

Available tools:

| Tool | Description | Key parameters |
|---|---|---|
| `minify` | Minify source code with AST-aware comment processing | `code`, `lang`, optional `map`, `markers` |
| `context` | Extract relevant code context for a query within a budget | `code`, `lang`, `query`, optional `budget`, `byte_budget`, `map`, `markers` |
| `context_files` | Search files on disk for relevant code context | `paths` (files/dirs/globs), `query`, optional `budget`, `byte_budget`, `lang`, `map`, `markers`, `preview` |
| `apply_edits` | Apply edits to original files using a symbol map | `symbol_map`, `edits`, optional `dry_run` |
| `stats` | Get session token savings and cost estimates | optional `model` |

When `map=true`, the `minify`, `context`, and `context_files` tools return a JSON object with both the `output` and the `symbol_map`, which can then be passed to `apply_edits`.

The `budget` parameter is in **tokens** (default: 1000). Use `byte_budget` for an optional secondary byte limit.

The `context_files` tool is the most useful for discovery — Claude can search a codebase for relevant symbols without reading all files first:

```json
{
  "paths": ["src/", "lib/**/*.py"],
  "query": "authentication and session management",
  "budget": 500,
  "map": true,
  "markers": true
}
```

Set `preview=true` to get a symbol table of contents before requesting full code:

```json
{
  "paths": ["src/"],
  "query": "authentication",
  "preview": true
}
```

The `stats` tool returns session-level token savings and cost estimates:

```json
{
  "session": {
    "invocations": 15,
    "files_processed": 42,
    "original_tokens": 45000,
    "output_tokens": 28000,
    "tokens_saved": 17000,
    "savings_percent": 37.8,
    "estimated_savings": {
      "model": "sonnet",
      "input_price_per_million": 3.0,
      "dollars_saved": 0.051
    }
  }
}
```

### As Claude Code hooks (automatic round-trip)

preprompt ships hook scripts that make the entire minify → edit → apply cycle **automatic**. Claude reads minified code (saving tokens), and when it edits, the changes are transparently applied to the original files.

#### How it works

1. **Read hook** (PreToolUse): When Claude reads a source file, the hook temporarily swaps it with minified content on disk. Claude reads the minified version from the original path, preserving file tracking.
2. **Read restore** (PostToolUse): Immediately after Read completes, the original file is restored from a backup.
3. **Edit hook** (PreToolUse): When Claude edits, its `old_string` may reference minified content. The hook translates it to original coordinates before the Edit executes. Code lines match directly (~90% of cases); compressed comments are translated via the cached symbol map.
4. **Write guard** (PreToolUse): Full-file Write operations on minified-read files are blocked — the content would be based on the minified version. Claude is told to use Edit instead.

#### Self-healing backup protocol

The Read hook creates a `.backup` file before swapping. If Claude Code is interrupted mid-swap, the backup persists. Every hook invocation starts by scanning for stale backups and restoring them automatically. This makes the mechanism self-healing across sessions.

#### Installation

1. Copy the hook scripts to your project:

```bash
# From the preprompt repo, copy hooks to your target project
mkdir -p /path/to/your/project/.claude/hooks
cp hooks/preprompt-common.sh hooks/preprompt-read-hook.sh hooks/preprompt-post-read-hook.sh hooks/preprompt-edit-hook.sh /path/to/your/project/.claude/hooks/
chmod +x /path/to/your/project/.claude/hooks/preprompt-*.sh
```

2. Configure hooks in the project's `.claude/settings.local.json` (or `.claude/settings.json`). Use **absolute paths** to the hook scripts:

```json
{
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "Read",
        "hooks": [
          {
            "type": "command",
            "command": "/absolute/path/to/your/project/.claude/hooks/preprompt-read-hook.sh"
          }
        ]
      },
      {
        "matcher": "Edit",
        "hooks": [
          {
            "type": "command",
            "command": "/absolute/path/to/your/project/.claude/hooks/preprompt-edit-hook.sh"
          }
        ]
      },
      {
        "matcher": "Write",
        "hooks": [
          {
            "type": "command",
            "command": "/absolute/path/to/your/project/.claude/hooks/preprompt-edit-hook.sh"
          }
        ]
      }
    ],
    "PostToolUse": [
      {
        "matcher": "Read",
        "hooks": [
          {
            "type": "command",
            "command": "/absolute/path/to/your/project/.claude/hooks/preprompt-post-read-hook.sh"
          }
        ]
      }
    ]
  }
}
```

#### Cache management

The hooks cache minified files and symbol maps in `.preprompt/cache/` under the project directory. Cache entries are automatically invalidated when the original file is modified (mtime comparison).

To clear the cache manually:

```bash
rm -rf .preprompt/cache/
```

Add `.preprompt/` to your `.gitignore`.

#### Translating edits

When Claude's edit includes text from the minified version (e.g., a compressed docstring), the Edit hook uses `preprompt translate-edit` to map it back:

```bash
# Translate an old_string from minified to original coordinates
preprompt translate-edit \
    --original src/auth.py \
    --minified .preprompt/cache/files/abc123.min \
    --map .preprompt/cache/files/abc123.map.json \
    --old-string "# Auth user via username/password. Returns User|None."

# Or pipe old_string via stdin
echo "# Auth user via username/password." | preprompt translate-edit \
    --original src/auth.py \
    --minified .preprompt/cache/files/abc123.min \
    --map .preprompt/cache/files/abc123.map.json
```

Output (JSON):
```json
{"old_string": "    \"\"\"\n    Authenticate a user by their username and password.\n    ...\n    \"\"\""}
```

#### Fallback behavior

If the Edit hook cannot translate an `old_string` (e.g., it spans multiple symbols), it blocks the edit and tells Claude to either:
- Re-read the original file and retry the edit
- Use the preprompt MCP `apply_edits` tool with symbol-level targeting

#### Requirements

The hook scripts require `jq` for JSON processing. Install it with your system package manager (e.g., `apt install jq`, `brew install jq`, `dnf install jq`).

## Building from source

```bash
cargo build --release
cargo test
cargo clippy --all-targets --all-features --workspace -- -D clippy::all
```

## License

Apache-2.0
