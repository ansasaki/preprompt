// Copyright 2024 Example Corp. All rights reserved.
// Licensed under the Apache License, Version 2.0.

//! HTTP request handler module.
//!
//! This module provides the core request handling functionality
//! for the web server, including routing, middleware, and
//! response generation.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Maximum allowed request body size in bytes.
const MAX_BODY_SIZE: usize = 10 * 1024 * 1024; // 10 MB

/// Default request timeout.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Represents an HTTP request.
///
/// This struct contains all the information about an incoming
/// HTTP request, including the method, path, headers, and body.
///
/// # Examples
///
/// ```
/// let request = Request::new("GET", "/api/users");
/// assert_eq!(request.method(), "GET");
/// ```
#[derive(Debug, Clone)]
pub struct Request {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Option<Vec<u8>>,
    received_at: Instant,
}

impl Request {
    /// Create a new request with the given method and path.
    ///
    /// # Arguments
    ///
    /// * `method` - The HTTP method (GET, POST, etc.)
    /// * `path` - The request path
    ///
    /// # Returns
    ///
    /// A new `Request` instance with empty headers and no body.
    pub fn new(method: &str, path: &str) -> Self {
        Self {
            method: method.to_string(),
            path: path.to_string(),
            headers: HashMap::new(),
            body: None,
            received_at: Instant::now(),
        }
    }

    /// Get the HTTP method.
    pub fn method(&self) -> &str {
        &self.method
    }

    /// Get the request path.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Add a header to the request.
    ///
    /// # Arguments
    ///
    /// * `key` - The header name
    /// * `value` - The header value
    pub fn add_header(&mut self, key: &str, value: &str) {
        self.headers.insert(key.to_string(), value.to_string());
    }

    /// Get a header value by name.
    ///
    /// # Arguments
    ///
    /// * `key` - The header name to look up
    ///
    /// # Returns
    ///
    /// The header value if present, None otherwise.
    pub fn header(&self, key: &str) -> Option<&str> {
        self.headers.get(key).map(|s| s.as_str())
    }

    /// Set the request body.
    ///
    /// # Arguments
    ///
    /// * `body` - The raw body bytes
    ///
    /// # Errors
    ///
    /// Returns an error if the body exceeds MAX_BODY_SIZE.
    pub fn set_body(&mut self, body: Vec<u8>) -> Result<(), RequestError> {
        if body.len() > MAX_BODY_SIZE {
            return Err(RequestError::BodyTooLarge(body.len()));
        }
        self.body = Some(body);
        Ok(())
    }

    /// Check if the request has timed out.
    pub fn is_timed_out(&self) -> bool {
        self.received_at.elapsed() > REQUEST_TIMEOUT
    }

    /// Get the content type from headers.
    pub fn content_type(&self) -> Option<&str> {
        self.header("Content-Type")
    }
}

/// Represents an HTTP response.
///
/// # Examples
///
/// ```
/// let response = Response::ok("Hello, world!");
/// assert_eq!(response.status(), 200);
/// ```
#[derive(Debug)]
pub struct Response {
    status: u16,
    headers: HashMap<String, String>,
    body: String,
}

impl Response {
    /// Create a 200 OK response with the given body.
    pub fn ok(body: &str) -> Self {
        Self {
            status: 200,
            headers: HashMap::new(),
            body: body.to_string(),
        }
    }

    /// Create a 404 Not Found response.
    pub fn not_found() -> Self {
        Self {
            status: 404,
            headers: HashMap::new(),
            body: "Not Found".to_string(),
        }
    }

    /// Create a 500 Internal Server Error response.
    pub fn internal_error(message: &str) -> Self {
        Self {
            status: 500,
            headers: HashMap::new(),
            body: message.to_string(),
        }
    }

    /// Create a 401 Unauthorized response.
    pub fn unauthorized() -> Self {
        Self {
            status: 401,
            headers: HashMap::new(),
            body: "Unauthorized".to_string(),
        }
    }

    /// Get the response status code.
    pub fn status(&self) -> u16 {
        self.status
    }

    /// Add a header to the response.
    pub fn add_header(&mut self, key: &str, value: &str) {
        self.headers.insert(key.to_string(), value.to_string());
    }
}

/// Errors that can occur during request processing.
#[derive(Debug)]
pub enum RequestError {
    /// The request body exceeds the maximum allowed size.
    BodyTooLarge(usize),
    /// The request timed out.
    Timeout,
    /// An internal processing error occurred.
    Internal(String),
}

impl std::fmt::Display for RequestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BodyTooLarge(size) => {
                write!(f, "body too large: {size} bytes (max: {MAX_BODY_SIZE})")
            }
            Self::Timeout => write!(f, "request timed out"),
            Self::Internal(msg) => write!(f, "internal error: {msg}"),
        }
    }
}

impl std::error::Error for RequestError {}

/// A route handler function type.
type Handler = Arc<dyn Fn(&Request) -> Response + Send + Sync>;

/// Simple HTTP router.
///
/// Routes incoming requests to handler functions based on
/// the request method and path.
///
/// # Examples
///
/// ```
/// let mut router = Router::new();
/// router.get("/api/health", |_req| Response::ok("ok"));
/// ```
pub struct Router {
    routes: Vec<(String, String, Handler)>,
}

impl Router {
    /// Create a new empty router.
    pub fn new() -> Self {
        Self { routes: Vec::new() }
    }

    /// Register a GET route handler.
    ///
    /// # Arguments
    ///
    /// * `path` - The URL path to match
    /// * `handler` - The function to handle matching requests
    pub fn get<F>(&mut self, path: &str, handler: F)
    where
        F: Fn(&Request) -> Response + Send + Sync + 'static,
    {
        self.routes
            .push(("GET".to_string(), path.to_string(), Arc::new(handler)));
    }

    /// Register a POST route handler.
    ///
    /// # Arguments
    ///
    /// * `path` - The URL path to match
    /// * `handler` - The function to handle matching requests
    pub fn post<F>(&mut self, path: &str, handler: F)
    where
        F: Fn(&Request) -> Response + Send + Sync + 'static,
    {
        self.routes
            .push(("POST".to_string(), path.to_string(), Arc::new(handler)));
    }

    /// Route a request to the appropriate handler.
    ///
    /// Searches for a matching route based on the request method
    /// and path. Returns a 404 response if no match is found.
    ///
    /// # Arguments
    ///
    /// * `request` - The incoming request to route
    ///
    /// # Returns
    ///
    /// The response from the matched handler, or 404 if not found.
    pub fn handle(&self, request: &Request) -> Response {
        // Check for timeout first
        if request.is_timed_out() {
            return Response::internal_error("Request timed out");
        }

        // Find matching route
        for (method, path, handler) in &self.routes {
            if method == request.method() && path == request.path() {
                return handler(request);
            }
        }

        // No matching route found
        Response::not_found()
    }
}

// TODO: Add middleware support (logging, auth, CORS)
// TODO: Add path parameter extraction (/users/:id)

impl Default for Router {
    fn default() -> Self {
        Self::new()
    }
}
