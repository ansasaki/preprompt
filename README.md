# preprompt

A token-reducing preprocessor for AI code assistant prompts. Uses tree-sitter AST parsing to intelligently compress code context while preserving semantic meaning.

## Why

Code assistant tools charge per token. The largest cost driver is code context — full files sent when only a few functions matter, verbose docstrings, license headers, and redundant comments. preprompt strips the noise and keeps the signal.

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

Typical savings: **35-45% byte reduction** on real-world code.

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

```bash
# Minify files
preprompt minify src/auth.rs src/middleware.rs

# Show before/after stats
preprompt minify --stats src/*.py

# Pipe mode (--lang required)
cat file.go | preprompt minify --lang go

# Extract relevant context for a query within a byte budget
preprompt context --query "fix the auth bug" --budget 4000 src/

# Context extraction with stats
preprompt context --query "authentication" --budget 2000 --stats src/
```

### Context extraction

The `context` subcommand extracts only the code relevant to your query, within a byte budget:

1. Parses all source files and extracts top-level symbols (functions, classes, structs, etc.)
2. Scores each symbol by relevance to your query using keyword + stem matching
3. Includes symbols ranked by score until the byte budget is reached
4. Automatically includes dependencies of relevant symbols
5. Applies minification to the output

This is the highest-impact feature — it can reduce a large codebase to just the relevant context, achieving **90%+ savings**.

## Building from source

```bash
cargo build --release
cargo test
cargo clippy
```

## License

Apache-2.0
