// Copyright 2024 Example Corp. All rights reserved.
// Licensed under MIT.

// Package cache provides a thread-safe in-memory cache
// with TTL-based expiration and LRU eviction.
package cache

import (
	"fmt"
	"sync"
	"time"
)

// DefaultTTL is the default time-to-live for cache entries.
const DefaultTTL = 5 * time.Minute

// MaxEntries is the maximum number of entries the cache can hold.
const MaxEntries = 10000

// Entry represents a single cache entry with value and expiration.
type Entry struct {
	// Value is the cached data.
	Value interface{}
	// ExpiresAt is when this entry should be considered stale.
	ExpiresAt time.Time
	// CreatedAt is when this entry was first added.
	CreatedAt time.Time
	// AccessCount tracks how many times this entry has been read.
	AccessCount int64
}

// IsExpired returns true if the entry has passed its expiration time.
func (e *Entry) IsExpired() bool {
	return time.Now().After(e.ExpiresAt)
}

// Cache is a thread-safe in-memory cache with TTL support.
//
// It uses a read-write mutex for concurrent access and
// automatically evicts expired entries on read operations.
type Cache struct {
	mu      sync.RWMutex
	entries map[string]*Entry
	ttl     time.Duration
	maxSize int
	stats   Stats
}

// Stats tracks cache performance metrics.
type Stats struct {
	Hits       int64
	Misses     int64
	Evictions  int64
	Expirations int64
}

// HitRate returns the cache hit rate as a percentage.
// Returns 0 if no requests have been made.
func (s *Stats) HitRate() float64 {
	total := s.Hits + s.Misses
	if total == 0 {
		return 0
	}
	return float64(s.Hits) / float64(total) * 100
}

// New creates a new Cache with the given TTL.
// If ttl is 0, DefaultTTL is used.
// If maxSize is 0, MaxEntries is used.
func New(ttl time.Duration, maxSize int) *Cache {
	if ttl == 0 {
		ttl = DefaultTTL
	}
	if maxSize == 0 {
		maxSize = MaxEntries
	}
	return &Cache{
		entries: make(map[string]*Entry),
		ttl:     ttl,
		maxSize: maxSize,
	}
}

// Get retrieves a value from the cache.
// Returns the value and true if found and not expired,
// or nil and false otherwise.
//
// This method is safe for concurrent use.
func (c *Cache) Get(key string) (interface{}, bool) {
	c.mu.RLock()
	entry, ok := c.entries[key]
	c.mu.RUnlock()

	if !ok {
		c.mu.Lock()
		c.stats.Misses++
		c.mu.Unlock()
		return nil, false
	}

	if entry.IsExpired() {
		// We use a write lock here because we need to delete the entry
		c.mu.Lock()
		delete(c.entries, key)
		c.stats.Expirations++
		c.stats.Misses++
		c.mu.Unlock()
		return nil, false
	}

	c.mu.Lock()
	entry.AccessCount++
	c.stats.Hits++
	c.mu.Unlock()

	return entry.Value, true
}

// Set adds or updates a value in the cache with the default TTL.
// If the cache is full, the least recently used entry is evicted.
func (c *Cache) Set(key string, value interface{}) {
	c.SetWithTTL(key, value, c.ttl)
}

// SetWithTTL adds or updates a value with a custom TTL.
func (c *Cache) SetWithTTL(key string, value interface{}, ttl time.Duration) {
	c.mu.Lock()
	defer c.mu.Unlock()

	// Evict if at capacity
	if len(c.entries) >= c.maxSize {
		c.evictLRU()
	}

	c.entries[key] = &Entry{
		Value:     value,
		ExpiresAt: time.Now().Add(ttl),
		CreatedAt: time.Now(),
	}
}

// Delete removes an entry from the cache.
func (c *Cache) Delete(key string) {
	c.mu.Lock()
	delete(c.entries, key)
	c.mu.Unlock()
}

// Clear removes all entries from the cache.
func (c *Cache) Clear() {
	c.mu.Lock()
	c.entries = make(map[string]*Entry)
	c.mu.Unlock()
}

// Size returns the number of entries in the cache.
func (c *Cache) Size() int {
	c.mu.RLock()
	defer c.mu.RUnlock()
	return len(c.entries)
}

// GetStats returns a copy of the current cache statistics.
func (c *Cache) GetStats() Stats {
	c.mu.RLock()
	defer c.mu.RUnlock()
	return c.stats
}

// evictLRU removes the least recently used entry from the cache.
// Must be called with the write lock held.
func (c *Cache) evictLRU() {
	var lruKey string
	var lruAccess int64 = -1

	for key, entry := range c.entries {
		// First remove any expired entries
		if entry.IsExpired() {
			delete(c.entries, key)
			c.stats.Expirations++
			continue
		}
		if lruAccess == -1 || entry.AccessCount < lruAccess {
			lruKey = key
			lruAccess = entry.AccessCount
		}
	}

	if lruKey != "" {
		delete(c.entries, lruKey)
		c.stats.Evictions++
	}
}

// TODO: Add periodic background cleanup of expired entries
// TODO: Add cache warming from a persistent store

// String returns a summary of the cache state.
func (c *Cache) String() string {
	c.mu.RLock()
	defer c.mu.RUnlock()
	return fmt.Sprintf("Cache{size=%d, maxSize=%d, hitRate=%.1f%%}",
		len(c.entries), c.maxSize, c.stats.HitRate())
}
