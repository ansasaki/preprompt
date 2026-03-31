// Copyright 2024 Example Corp. All rights reserved.
// MIT License

/**
 * User management service.
 *
 * Handles user CRUD operations, authentication state,
 * and profile management. Uses the repository pattern
 * for data access abstraction.
 *
 * @module UserService
 */

import { EventEmitter } from 'events';

/** Maximum number of users per organization. */
const MAX_USERS_PER_ORG = 1000;

/** Default pagination page size. */
const DEFAULT_PAGE_SIZE = 20;

/**
 * Represents a user in the system.
 *
 * @interface User
 */
interface User {
  /** Unique user identifier */
  id: string;
  /** User's display name */
  name: string;
  /** User's email address */
  email: string;
  /** Organization the user belongs to */
  orgId: string;
  /** When the user was created */
  createdAt: Date;
  /** When the user was last active */
  lastActiveAt: Date | null;
  /** User's role in the organization */
  role: 'admin' | 'member' | 'viewer';
}

/**
 * Options for querying users.
 *
 * @interface UserQueryOptions
 */
interface UserQueryOptions {
  /** Filter by organization ID */
  orgId?: string;
  /** Filter by role */
  role?: User['role'];
  /** Page number (1-based) */
  page?: number;
  /** Number of results per page */
  pageSize?: number;
  /** Sort field */
  sortBy?: keyof User;
  /** Sort direction */
  sortOrder?: 'asc' | 'desc';
}

/**
 * Result of a paginated query.
 */
interface PaginatedResult<T> {
  items: T[];
  total: number;
  page: number;
  pageSize: number;
  hasMore: boolean;
}

/**
 * Error thrown when a user operation fails.
 */
class UserError extends Error {
  constructor(
    message: string,
    public readonly code: string,
    public readonly userId?: string
  ) {
    super(message);
    this.name = 'UserError';
  }
}

/**
 * Service for managing users.
 *
 * Provides methods for creating, reading, updating, and
 * deleting users. Emits events for user lifecycle changes
 * that can be consumed by other services.
 *
 * @example
 * ```typescript
 * const service = new UserService(repository);
 * const user = await service.createUser({
 *   name: 'Alice',
 *   email: 'alice@example.com',
 *   orgId: 'org-123',
 * });
 * ```
 */
class UserService extends EventEmitter {
  private repository: Map<string, User>;

  /**
   * Create a new UserService.
   *
   * @param initialUsers - Optional initial set of users
   */
  constructor(initialUsers?: User[]) {
    super();
    this.repository = new Map();
    if (initialUsers) {
      for (const user of initialUsers) {
        this.repository.set(user.id, user);
      }
    }
  }

  /**
   * Create a new user.
   *
   * Validates the input, checks organization limits,
   * and emits a 'user:created' event on success.
   *
   * @param input - The user creation parameters
   * @returns The newly created user
   * @throws UserError if validation fails or org limit reached
   */
  async createUser(input: Omit<User, 'id' | 'createdAt' | 'lastActiveAt'>): Promise<User> {
    // Validate email format
    if (!input.email.includes('@')) {
      throw new UserError('Invalid email format', 'INVALID_EMAIL');
    }

    // Check org user limit
    const orgUserCount = this.countUsersInOrg(input.orgId);
    if (orgUserCount >= MAX_USERS_PER_ORG) {
      throw new UserError(
        `Organization ${input.orgId} has reached the maximum user limit`,
        'ORG_LIMIT_REACHED'
      );
    }

    // Check for duplicate email
    const existing = this.findByEmail(input.email);
    if (existing) {
      throw new UserError(
        `Email ${input.email} is already in use`,
        'DUPLICATE_EMAIL',
        existing.id
      );
    }

    const user: User = {
      ...input,
      id: this.generateId(),
      createdAt: new Date(),
      lastActiveAt: null,
    };

    this.repository.set(user.id, user);
    this.emit('user:created', user);
    return user;
  }

  /**
   * Get a user by ID.
   *
   * @param id - The user ID to look up
   * @returns The user if found, null otherwise
   */
  async getUser(id: string): Promise<User | null> {
    return this.repository.get(id) ?? null;
  }

  /**
   * Query users with pagination and filtering.
   *
   * @param options - Query options for filtering and pagination
   * @returns Paginated result set
   */
  async queryUsers(options: UserQueryOptions = {}): Promise<PaginatedResult<User>> {
    const page = options.page ?? 1;
    const pageSize = options.pageSize ?? DEFAULT_PAGE_SIZE;

    let users = Array.from(this.repository.values());

    // Apply filters
    if (options.orgId) {
      users = users.filter(u => u.orgId === options.orgId);
    }
    if (options.role) {
      users = users.filter(u => u.role === options.role);
    }

    // Sort
    if (options.sortBy) {
      const sortKey = options.sortBy;
      const sortDir = options.sortOrder === 'desc' ? -1 : 1;
      users.sort((a, b) => {
        const aVal = a[sortKey];
        const bVal = b[sortKey];
        if (aVal < bVal) return -1 * sortDir;
        if (aVal > bVal) return 1 * sortDir;
        return 0;
      });
    }

    const total = users.length;
    const start = (page - 1) * pageSize;
    const items = users.slice(start, start + pageSize);

    return {
      items,
      total,
      page,
      pageSize,
      hasMore: start + pageSize < total,
    };
  }

  /**
   * Update a user's profile.
   *
   * @param id - The user ID to update
   * @param updates - Partial user data to merge
   * @returns The updated user
   * @throws UserError if the user is not found
   */
  async updateUser(id: string, updates: Partial<Pick<User, 'name' | 'email' | 'role'>>): Promise<User> {
    const user = this.repository.get(id);
    if (!user) {
      throw new UserError(`User ${id} not found`, 'NOT_FOUND', id);
    }

    // We validate email changes separately because they affect uniqueness
    if (updates.email && updates.email !== user.email) {
      const existing = this.findByEmail(updates.email);
      if (existing) {
        throw new UserError(
          `Email ${updates.email} is already in use`,
          'DUPLICATE_EMAIL',
          existing.id
        );
      }
    }

    const updated = { ...user, ...updates };
    this.repository.set(id, updated);
    this.emit('user:updated', updated);
    return updated;
  }

  /**
   * Delete a user.
   *
   * @param id - The user ID to delete
   * @throws UserError if the user is not found
   */
  async deleteUser(id: string): Promise<void> {
    const user = this.repository.get(id);
    if (!user) {
      throw new UserError(`User ${id} not found`, 'NOT_FOUND', id);
    }

    this.repository.delete(id);
    this.emit('user:deleted', { id, orgId: user.orgId });
  }

  // --- Private helpers ---

  /** Find a user by email address. */
  private findByEmail(email: string): User | undefined {
    return Array.from(this.repository.values()).find(u => u.email === email);
  }

  /** Count users in an organization. */
  private countUsersInOrg(orgId: string): number {
    return Array.from(this.repository.values()).filter(u => u.orgId === orgId).length;
  }

  /** Generate a unique user ID. */
  private generateId(): string {
    return `user-${Date.now()}-${Math.random().toString(36).substr(2, 9)}`;
  }
}

// TODO: Add batch operations (bulk create, bulk delete)
// FIXME: generateId is not truly unique under high concurrency

export { UserService, UserError, User, UserQueryOptions, PaginatedResult };
