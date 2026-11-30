import { createError } from "./errors.mjs";
import { executionError, recoverable } from "./failure.mjs";
import { snapshotTransferable } from "./transfer.mjs";
import { taskControl } from "./wire.mjs";

const maxDelay = 2147483647n;
const now = () => BigInt(Math.floor(performance.now()));

class Interruption extends Error {
  constructor(shutdown) {
    super(shutdown ? "runtime is shutting down" : "task was cancelled");
    this.shutdown = shutdown;
  }
}

function cancelled(event) {
  return event instanceof Interruption && !event.shutdown;
}

function shutdown(event) {
  return event instanceof Interruption && event.shutdown;
}

// A task owns its admissions until it publishes a stable completion. A
// successful non-root task hands pending admissions back to the root.
export class Scheduler {
  constructor(evaluate, onExit) {
    this.evaluate = evaluate;
    this.onExit = onExit;
    this.ready = [];
    this.open = new Set();
    this.ordinal = 0;
    this.root = null;
    this.result = null;
    this.exitStatus = 0;
    this.shutdownReason = null;
    this.wake = null;
  }

  run(entry) {
    this.root = this.task(entry, [], null, false);
    this.pump();
    return this.result ? this.finish() : this.runAsync();
  }

  async runAsync() {
    while (!this.result) {
      if (this.ready.length) {
        // Let browser timers publish between batches of ready tasks.
        await new Promise((resolve) => setTimeout(resolve, 0));
      } else {
        await new Promise((resolve) => {
          this.wake = resolve;
        });
      }
      this.pump();
    }
    return this.finish();
  }

  finish() {
    const { value, failure } = this.result;
    if (
      failure &&
      !(this.shutdownReason && failure.length === 1 && shutdown(failure[0]))
    ) {
      throw executionError(failure);
    }
    this.onExit?.(this.exitStatus);
    return value;
  }

  admit(owner) {
    const future = {
      id: this.ordinal++,
      owner,
      waiters: new Set(),
      outcome: null,
      task: null,
      timer: null,
      controlled: false,
    };
    owner.children.add(future);
    this.open.add(future);
    return future;
  }

  task(index, args, owner, masked, worker = false) {
    const future = owner ? this.admit(owner) : null;
    const task = {
      future,
      children: new Set(),
      closing: null,
      waiting: null,
      requested: null,
      queued: false,
      settled: false,
      masked,
      worker,
    };
    task.body = this.evaluate(index, args, task);
    if (future) future.task = task;
    this.enqueue(task);
    if (this.shutdownReason && !masked)
      this.requestTask(task, this.shutdownReason);
    return task;
  }

  startAsync(index, args, owner, masked) {
    return this.task(index, args, owner, masked || owner.masked).future;
  }

  spawnWorker(index, args, owner, masked) {
    // Admitting the job takes the Worker Domain's copy before it can run.
    return this.task(
      index,
      snapshotTransferable(args),
      owner,
      masked || owner.masked,
      true,
    ).future;
  }

  timer(milliseconds, owner) {
    const future = this.admit(owner);
    future.timer = { deadline: now() + milliseconds, handle: null };
    const arm = () => {
      const remaining = future.timer.deadline - now();
      const delay =
        remaining <= 0n
          ? 0
          : Number(remaining < maxDelay ? remaining : maxDelay);
      future.timer.handle = setTimeout(() => {
        if (now() < future.timer.deadline) arm();
        else this.publish(future, { value: undefined });
      }, delay);
    };
    arm();
    if (this.shutdownReason && !owner.masked)
      this.request(future, this.shutdownReason);
    return future;
  }

  enqueue(task) {
    if (task.settled || task.queued) return;
    task.queued = true;
    this.ready.push(task);
    const wake = this.wake;
    this.wake = null;
    wake?.();
  }

  pump() {
    for (let turns = 0; turns < 64 && this.ready.length; turns++) {
      const task = this.ready.shift();
      task.queued = false;
      if (task.settled) continue;
      if (task.closing) this.settle(task);
      else this.turn(task);
    }
  }

  turn(task) {
    let input;
    if (task.waiting) {
      const { future, protectedWait } = task.waiting;
      if (task.requested && !task.masked && !protectedWait) {
        input = { interruption: task.requested };
      } else if (future.outcome) {
        input = {};
      } else {
        return;
      }
      future.waiters.delete(task);
      task.waiting = null;
    }
    let step;
    try {
      step = task.body.next(input);
      if (step.done && task.worker && !step.value.failure) {
        step.value.value = snapshotTransferable(step.value.value);
      }
    } catch (error) {
      this.beginClose(task, { failure: [error] });
      return;
    }
    if (step.done) {
      this.beginClose(task, step.value);
    } else {
      task.waiting = step.value;
      step.value.future.waiters.add(task);
    }
  }

  observe(future) {
    const { owner } = future;
    owner?.children.delete(future);
    future.owner = null;
    if (owner?.closing) this.enqueue(owner);
    return future.outcome;
  }

  publish(future, outcome) {
    if (future.timer) clearTimeout(future.timer.handle);
    future.timer = null;
    future.task = null;
    future.outcome = outcome;
    this.open.delete(future);
    for (const task of future.waiters) this.enqueue(task);
    future.waiters.clear();
    if (!outcome.failure) this.observe(future);
    else if (future.owner?.closing) this.enqueue(future.owner);
  }

  requestTask(task, reason) {
    if (task.settled || task.requested) return false;
    task.requested = reason;
    if (
      task.closing ||
      (task.waiting && !task.waiting.protectedWait && !task.masked)
    ) {
      this.enqueue(task);
    }
    return true;
  }

  request(future, reason, explicit = false) {
    if (future.outcome || future.controlled || future.task?.requested)
      return false;
    if (explicit) {
      future.controlled = true;
      if (future.task) future.task.masked = false;
    }
    if (future.timer) {
      this.publish(future, { failure: [reason] });
      return true;
    }
    return this.requestTask(future.task, reason);
  }

  control(kind, value) {
    if (kind === taskControl.exitStatus) {
      if (value < 0n || value > 255n) return false;
      this.exitStatus = Number(value);
      return true;
    }
    if (kind === taskControl.shutdown) {
      if (this.shutdownReason) return false;
      this.shutdownReason = new Interruption(true);
      this.requestTask(this.root, this.shutdownReason);
      for (const future of this.open) {
        if (!future.task?.masked) this.request(future, this.shutdownReason);
      }
      return true;
    }
    // Readiness queries can observe an elapsed timer during a run of
    // synchronous code, before its browser callback is delivered.
    if (value.timer && value.timer.deadline <= now()) {
      this.publish(value, { value: undefined });
    }
    if (kind === taskControl.ready) return !!value.outcome;
    return this.request(value, new Interruption(false), true);
  }

  beginClose(task, outcome) {
    if (task.future && (!outcome.failure || recoverable(outcome.failure))) {
      for (const future of task.children) {
        future.owner = this.root;
        this.root.children.add(future);
      }
      task.children.clear();
    }
    task.closing = outcome;
    task.body = null;
    this.settle(task);
  }

  settle(task) {
    const closing = task.closing;
    if (!closing.failure && task.requested && !task.masked) {
      closing.failure = [task.requested];
    }
    const parentFailed = !!closing.failure;
    if (parentFailed) {
      const reason = shutdown(closing.failure[0])
        ? this.shutdownReason
        : new Interruption(false);
      for (const child of task.children) {
        if (!child.task?.masked) this.request(child, reason);
      }
    }
    if ([...task.children].some((future) => !future.outcome)) return;

    let failure = closing.failure;
    const children = [...task.children].sort((a, b) => a.id - b.id);
    for (const child of children) {
      const detail = child.outcome.failure;
      if (!detail) continue;
      if (child.controlled && cancelled(detail[0])) {
        if (detail.length > 1) {
          failure ??= [createError(5n, "child task failure was not observed")];
          failure = failure.concat(detail.slice(1));
        }
      } else if (!failure && !recoverable(detail)) {
        failure = detail;
      } else {
        failure ??= [
          createError(
            5n,
            "child task failure was not observed",
            detail[0].fields?.[2],
          ),
        ];
        const expected =
          parentFailed &&
          (cancelled(detail[0]) ||
            (shutdown(failure[0]) && shutdown(detail[0])));
        failure = failure.concat(expected ? detail.slice(1) : detail);
      }
      child.owner = null;
    }
    task.children.clear();
    task.settled = true;
    const outcome = { value: closing.value, failure };
    if (task.future) this.publish(task.future, outcome);
    else this.result = outcome;
  }
}
