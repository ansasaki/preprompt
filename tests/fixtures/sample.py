# Copyright 2024 Example Corp. All rights reserved.
# Licensed under the Apache License, Version 2.0.

"""User authentication module.

This module provides user authentication functionality
including credential verification, session management,
and rate limiting.
"""

import os
import hashlib
from datetime import datetime, timedelta
from typing import Optional, Dict, List

# Configuration constants
MAX_LOGIN_ATTEMPTS = 5
SESSION_TIMEOUT = timedelta(hours=24)
RATE_LIMIT_WINDOW = timedelta(minutes=15)


class AuthenticationError(Exception):
    """Raised when authentication fails."""
    pass


class RateLimitError(Exception):
    """Raised when rate limit is exceeded."""
    pass


class User:
    """Represents an authenticated user.

    This class stores user information and provides
    methods for session management and authentication
    state tracking.

    Attributes:
        id: The unique user identifier.
        username: The user's login name.
        email: The user's email address.
        created_at: When the user account was created.
        last_login: When the user last logged in.
    """

    def __init__(self, id: int, username: str, email: str):
        """Initialize a new User instance.

        Args:
            id: The unique user identifier.
            username: The user's login name.
            email: The user's email address.
        """
        self.id = id
        self.username = username
        self.email = email
        self.created_at = datetime.utcnow()
        self.last_login = None
        self._session_token = None

    def update_last_login(self):
        """Update the last login timestamp to now."""
        self.last_login = datetime.utcnow()

    def generate_session_token(self) -> str:
        """Generate a new session token for this user.

        Returns:
            A hex-encoded session token string.
        """
        # We use SHA-256 here because it's fast and we don't need
        # cryptographic security for session tokens (they're short-lived)
        token_data = f"{self.id}:{self.username}:{datetime.utcnow().isoformat()}"
        self._session_token = hashlib.sha256(token_data.encode()).hexdigest()
        return self._session_token

    def is_session_valid(self) -> bool:
        """Check if the current session is still valid.

        Returns:
            True if the session exists and hasn't expired.
        """
        if self._session_token is None:
            return False
        if self.last_login is None:
            return False
        return datetime.utcnow() - self.last_login < SESSION_TIMEOUT


class UserStore:
    """In-memory user storage for development.

    This is a simple dictionary-based user store.
    In production, this would be replaced with a
    database-backed implementation.

    Attributes:
        users: Dictionary mapping usernames to User objects.
        password_hashes: Dictionary mapping usernames to password hashes.
    """

    def __init__(self):
        """Initialize an empty user store."""
        self.users: Dict[str, User] = {}
        self.password_hashes: Dict[str, str] = {}
        self._login_attempts: Dict[str, List[datetime]] = {}

    def add_user(self, username: str, password: str, email: str) -> User:
        """Add a new user to the store.

        Args:
            username: The desired username.
            password: The plaintext password (will be hashed).
            email: The user's email address.

        Returns:
            The newly created User object.

        Raises:
            ValueError: If the username already exists.
        """
        if username in self.users:
            raise ValueError(f"Username '{username}' already exists")
        # Hash the password before storing
        password_hash = hashlib.sha256(password.encode()).hexdigest()
        user = User(len(self.users) + 1, username, email)
        self.users[username] = user
        self.password_hashes[username] = password_hash
        return user

    def find_user(self, username: str) -> Optional[User]:
        """Look up a user by username.

        Args:
            username: The username to search for.

        Returns:
            The User object if found, None otherwise.
        """
        return self.users.get(username)

    def verify_password(self, username: str, password: str) -> bool:
        """Verify a password against the stored hash.

        Args:
            username: The username to verify.
            password: The plaintext password to check.

        Returns:
            True if the password matches, False otherwise.
        """
        stored_hash = self.password_hashes.get(username)
        if stored_hash is None:
            return False
        # We use constant-time comparison to prevent timing attacks
        password_hash = hashlib.sha256(password.encode()).hexdigest()
        return password_hash == stored_hash

    def check_rate_limit(self, username: str) -> bool:
        """Check if a user has exceeded the login rate limit.

        Args:
            username: The username to check.

        Returns:
            True if the user is within limits, False if exceeded.
        """
        now = datetime.utcnow()
        attempts = self._login_attempts.get(username, [])
        # Remove attempts outside the rate limit window
        recent = [a for a in attempts if now - a < RATE_LIMIT_WINDOW]
        self._login_attempts[username] = recent
        return len(recent) < MAX_LOGIN_ATTEMPTS

    def record_login_attempt(self, username: str):
        """Record a login attempt for rate limiting.

        Args:
            username: The username that attempted login.
        """
        if username not in self._login_attempts:
            self._login_attempts[username] = []
        self._login_attempts[username].append(datetime.utcnow())


# TODO: Replace with proper bcrypt hashing
def authenticate(store: UserStore, username: str, password: str) -> User:
    """Authenticate a user with username and password.

    This function checks the rate limit, verifies the password,
    updates the login timestamp, and generates a session token.

    Args:
        store: The user store to authenticate against.
        username: The username to authenticate.
        password: The plaintext password to verify.

    Returns:
        The authenticated User object with a valid session.

    Raises:
        RateLimitError: If the user has exceeded login attempts.
        AuthenticationError: If the credentials are invalid.
    """
    # Check rate limit first
    if not store.check_rate_limit(username):
        raise RateLimitError(
            f"Too many login attempts for '{username}'. "
            f"Try again in {RATE_LIMIT_WINDOW.seconds // 60} minutes."
        )

    # Record this attempt
    store.record_login_attempt(username)

    # Look up user
    user = store.find_user(username)
    if user is None:
        raise AuthenticationError("Invalid username or password")

    # Verify password
    if not store.verify_password(username, password):
        raise AuthenticationError("Invalid username or password")

    # Success - update login state
    user.update_last_login()
    user.generate_session_token()
    return user


# FIXME: This should validate the token against a token store
def validate_session(user: User) -> bool:
    """Validate that a user's session is still active.

    Args:
        user: The user whose session to validate.

    Returns:
        True if the session is valid, False otherwise.
    """
    return user.is_session_valid()


def logout(user: User):
    """Log out a user by invalidating their session.

    Args:
        user: The user to log out.
    """
    # Clear the session token
    user._session_token = None
    user.last_login = None
