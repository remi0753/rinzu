import { none } from "./wire.mjs";

export function readRoutes(reader) {
  const fatal = reader.items(() => reader.word());
  const target = reader.word();
  const error =
    target === none
      ? null
      : {
          target,
          cleanups: reader.items(() => reader.word()),
          releases: reader.items(() => reader.word()),
        };
  return { fatal, error };
}

export function recoverable(failure) {
  return (
    failure?.length > 0 && failure.every((event) => !(event instanceof Error))
  );
}

function merge(before, after) {
  if (!before?.length) return after?.length ? after : null;
  return after?.length ? before.concat(after) : before;
}

export function executionError(failure) {
  const [first, ...cleanup] = failure;
  if (first instanceof Error && cleanup.length === 0) return first;
  const message = (event) =>
    event instanceof Error ? event.message : event.fields[1];
  return new Error(
    message(first) +
      cleanup.map((event) => "; cleanup: " + message(event)).join(""),
    { cause: first instanceof Error ? first : first.hostCause },
  );
}

// Each finally suspends its incoming failure until the cleanup is done.
// The route retains pending control exits across catches inside that cleanup.
export class FailureFlow {
  constructor(failureBlock, blocks) {
    this.failureBlock = failureBlock;
    this.blocks = blocks;
    this.pending = null;
    this.origin = null;
    this.cleanups = [];
    this.groups = [];
    this.route = null;
    this.savedRoutes = new Map();
    this.returning = null;
  }

  beginCleanup(id) {
    this.cleanups.push({ id, incoming: this.pending });
    this.pending = null;
  }

  endCleanup(id) {
    const current = this.cleanups.at(-1);
    if (current?.id === id) {
      this.cleanups.pop();
      this.pending = merge(current.incoming, this.pending);
    }
  }

  follow(cleanups, target) {
    const [current, ...remaining] = cleanups.concat(target);
    this.route = { current, remaining };
    return current;
  }

  raise(failure, routes, origin = null) {
    this.pending ??= failure;
    this.origin = origin;
    const edge = routes?.error;
    if (edge && recoverable(this.pending)) {
      if (this.blocks.get(edge.target).catchInCleanup) {
        this.savedRoutes.set(edge.target, this.route);
      }
      for (const cleanup of edge.releases) this.endCleanup(cleanup);
      if (recoverable(this.pending)) {
        const destination = this.follow(edge.cleanups, edge.target);
        this.retainReturn();
        return destination;
      }
    }
    while (this.cleanups.length) this.endCleanup(this.cleanups.at(-1).id);
    const destination = this.follow(routes?.fatal ?? [], this.failureBlock);
    this.retainReturn();
    return destination;
  }

  retainReturn() {
    if (!this.returning) return;
    const { block } = this.returning;
    const contains = (route) =>
      route?.current === block || route?.remaining.includes(block);
    if (
      !contains(this.route) &&
      ![...this.savedRoutes.values()].some(contains)
    ) {
      this.returning = null;
    }
  }

  catch(block) {
    if (this.savedRoutes.has(block)) {
      this.route = this.savedRoutes.get(block);
      this.savedRoutes.delete(block);
    }
    const failure = this.pending;
    if (!recoverable(failure))
      throw new Error("Rinzu catch has no ordinary Error");
    this.pending = null;
    this.origin = null;
    return failure;
  }

  goto(block, target, chain, cleanup) {
    if (cleanup !== none) {
      this.endCleanup(cleanup);
      if (this.route?.current === cleanup || this.route?.current === block) {
        const [current, ...remaining] = this.route.remaining;
        if (current === undefined)
          throw new Error("Rinzu cleanup route has no destination");
        this.route = { current, remaining };
        return current;
      }
      if (this.pending) return this.failureBlock;
    }
    return chain.length ? this.follow(chain, target) : target;
  }

  enterGroup() {
    this.groups.push({ failures: [], observed: new Set() });
  }

  recordGroupError(block) {
    const origin = this.origin;
    const failure = this.catch(block);
    const group = this.groups.at(-1);
    if (!origin || !group.observed.has(origin)) group.failures.push(failure);
    if (origin) group.observed.add(origin);
  }

  finishGroup(handles) {
    const failures = this.groups.pop().failures.flat();
    const cleanup = this.cleanups.at(-1);
    const incoming = cleanup.incoming;
    if (incoming && !recoverable(incoming)) {
      cleanup.incoming = merge(incoming, failures);
      return [];
    }
    const combined = merge(failures, incoming);
    cleanup.incoming = handles ? null : combined;
    return handles ? (combined ?? []) : [];
  }
}
