import { none, op, Reader } from "./wire.mjs";
import { arithmetic, compare, convert, negate } from "./values.mjs";
import { createError, matchErrors, option, readLocation } from "./errors.mjs";
import { collection, RinzuMap } from "./collections.mjs";
import { textOperation } from "./text.mjs";
import { display } from "./display.mjs";
import { FailureFlow, readRoutes } from "./failure.mjs";
import { invokeNative } from "./native-link.mjs";
import { Scheduler } from "./tasks.mjs";

const encoder = new TextEncoder();

class Frame {
  constructor({ entry, failure, blocks }, args, cleanupMask = false) {
    this.blocks = blocks;
    this.args = args;
    this.locals = new Map();
    this.values = new Map();
    this.flow = new FailureFlow(failure, blocks);
    this.cleanupMask = cleanupMask;
    this.jump(entry);
  }

  jump(target) {
    const block = this.blocks.get(target);
    if (!block) throw new Error("Missing Rinzu IR block " + target);
    this.block = target;
    this.reader = new Reader(block.bytes);
    if (
      this.flow.returning?.block === target &&
      this.flow.route?.current === target
    ) {
      this.reader.offset = block.terminator;
    }
  }

  readValue() {
    return this.values.get(this.reader.word());
  }

  readValues() {
    return this.reader.items(() => this.readValue());
  }

  raise(failure, routes, origin) {
    this.jump(this.flow.raise(failure, routes, origin));
  }

  inCleanup() {
    return this.cleanupMask || this.flow.cleanups.length > 0;
  }
}

function length(value, measure) {
  if (measure === 0) return value.length;
  if (measure === 1) return encoder.encode(value).length;
  let scalars = 0;
  for (let index = 0; index < value.length; index++) {
    if (value.codePointAt(index) > 0xffff) index++;
    scalars++;
  }
  return scalars;
}

export function runProgram(
  program,
  write = (text) => console.log(text),
  onExit,
) {
  const scheduler = new Scheduler(
    (index, args, task) =>
      execute(program, index, args, scheduler, task, write),
    onExit,
  );
  return scheduler.run(program.entry);
}

function* execute(
  { functions, layouts, native },
  index,
  args,
  scheduler,
  task,
  write,
) {
  const callers = [];
  let frame = new Frame(functions[index], args);
  for (;;) {
    const reader = frame.reader;
    const values = frame.values;
    let opcode = reader.byte();
    const routes = opcode === op.routes ? readRoutes(reader) : null;
    if (routes) opcode = reader.byte();
    let completion;
    switch (opcode) {
      case op.string:
        values.set(reader.word(), reader.text());
        break;
      case op.unit:
        values.set(reader.word(), undefined);
        break;
      case op.bool:
        values.set(reader.word(), reader.byte() === 1);
        break;
      case op.integer:
        values.set(reader.word(), reader.integer(reader.byte() === 1));
        break;
      case op.float:
        values.set(reader.word(), reader.float());
        break;
      case op.bytes:
        values.set(reader.word(), reader.field());
        break;
      case op.bytesPad: {
        const result = reader.word();
        const bytes = frame.readValue();
        const padded = new Uint8Array(reader.word());
        padded.set(bytes);
        values.set(result, padded);
        break;
      }
      case op.loadLocal:
        values.set(reader.word(), frame.locals.get(reader.text()));
        break;
      case op.declareLocal:
        frame.locals.delete(reader.text());
        break;
      case op.checkLocal: {
        const name = reader.text();
        const location = readLocation(reader);
        if (!frame.locals.has(name)) {
          frame.raise(
            [createError(8n, "local binding has no value", location)],
            routes,
          );
        }
        break;
      }
      case op.storeLocal:
        frame.locals.set(reader.text(), frame.readValue());
        break;
      case op.parameter:
        values.set(reader.word(), frame.args[reader.word()]);
        break;
      case op.nativeWasmCall: {
        const result = reader.word();
        const binding = native[reader.word()];
        const args = frame.readValues();
        const [file, line, column] =
          readLocation(reader).fields[0]?.fields ?? [];
        try {
          values.set(result, invokeNative(binding, args));
        } catch (error) {
          const failure = file
            ? new Error(`${file}:${line}:${column}: ${error.message}`, {
                cause: error,
              })
            : error;
          frame.raise([failure], routes);
        }
        break;
      }
      case op.spawn: {
        const result = reader.word();
        const index = reader.word();
        const args = frame.readValues();
        try {
          values.set(
            result,
            scheduler.spawnWorker(index, args, task, frame.inCleanup()),
          );
        } catch (error) {
          frame.raise([error], routes);
        }
        break;
      }
      case op.call: {
        const result = reader.word();
        const index = reader.word();
        const fn = functions[index];
        const args = frame.readValues();
        if (fn.isAsync) {
          values.set(
            result,
            scheduler.startAsync(index, args, task, frame.inCleanup()),
          );
        } else {
          callers.push({ frame, result, routes });
          frame = new Frame(fn, args, frame.inCleanup());
        }
        break;
      }
      case op.poll:
        if (task.requested && !task.masked && !frame.inCleanup())
          frame.raise([task.requested], routes);
        break;
      case op.await: {
        const result = reader.word();
        const future = frame.readValue();
        if (!future.outcome) {
          const resumed = yield { future, protectedWait: frame.inCleanup() };
          if (resumed.interruption) {
            frame.raise([resumed.interruption], routes);
            break;
          }
        }
        const outcome = scheduler.observe(future);
        if (outcome.failure) frame.raise(outcome.failure, routes, future);
        else values.set(result, outcome.value);
        break;
      }
      case op.timer: {
        const result = reader.word();
        const milliseconds = frame.readValue();
        const location = readLocation(reader);
        if (milliseconds < 0n) {
          frame.raise(
            [
              createError(
                1n,
                "numeric conversion is out of range or loses required integer precision",
                location,
              ),
            ],
            routes,
          );
        } else {
          values.set(result, scheduler.timer(milliseconds, task));
        }
        break;
      }
      case op.taskControl: {
        const result = reader.word();
        const kind = reader.byte();
        const id = reader.word();
        values.set(
          result,
          scheduler.control(kind, id === none ? undefined : values.get(id)),
        );
        break;
      }
      case op.negate: {
        const result = reader.word();
        const value = frame.readValue();
        try {
          values.set(result, negate(reader.byte(), value));
        } catch (error) {
          frame.raise([error], routes);
        }
        break;
      }
      case op.not:
        values.set(reader.word(), !frame.readValue());
        break;
      case op.arithmetic: {
        const result = reader.word();
        const operator = reader.byte();
        const left = frame.readValue();
        const right = frame.readValue();
        try {
          values.set(result, arithmetic(reader.byte(), operator, left, right));
        } catch (error) {
          frame.raise([error], routes);
        }
        break;
      }
      case op.compare: {
        const result = reader.word();
        const operator = reader.byte();
        values.set(
          result,
          compare(operator, frame.readValue(), frame.readValue()),
        );
        break;
      }
      case op.convert: {
        const result = reader.word();
        const operand = frame.readValue();
        const converted = convert(reader.byte(), operand);
        const location = readLocation(reader);
        if (converted === undefined) {
          frame.raise(
            [
              createError(
                1n,
                "numeric conversion is out of range or loses required integer precision",
                location,
              ),
            ],
            routes,
          );
        } else {
          values.set(result, converted);
        }
        break;
      }
      case op.format: {
        const result = reader.word();
        const parts = reader.items(() => {
          const value = frame.readValue();
          return display(layouts, reader.word(), value);
        });
        values.set(result, parts.join(""));
        break;
      }
      case op.stdout: {
        const result = reader.word();
        const value = frame.readValue();
        const text = display(layouts, reader.word(), value);
        const newline = reader.byte() === 1;
        const location = readLocation(reader);
        try {
          write(text, newline);
          values.set(result, undefined);
        } catch (cause) {
          frame.raise(
            [createError(6n, "I/O operation failed", location, cause)],
            routes,
          );
        }
        break;
      }
      case op.catchErrors:
        values.set(reader.word(), frame.flow.catch(frame.block));
        break;
      case op.beginCleanup:
        frame.flow.beginCleanup(reader.word());
        break;
      case op.enterErrorGroup:
        frame.flow.enterGroup();
        break;
      case op.recordError:
        frame.flow.recordGroupError(frame.block);
        break;
      case op.finishErrorGroup:
        values.set(reader.word(), frame.flow.finishGroup(reader.byte() === 1));
        break;
      case op.groupOutcome:
        frame.flow.endCleanup(reader.word());
        if (frame.flow.pending) frame.raise(frame.flow.pending, routes);
        break;
      case op.namedError: {
        const result = reader.word();
        const identity = reader.text();
        values.set(result, { identity, fields: frame.readValues() });
        break;
      }
      case op.createError: {
        const result = reader.word();
        const code = frame.readValue();
        values.set(result, createError(code, frame.readValue()));
        break;
      }
      case op.errorCode:
        values.set(reader.word(), option(frame.readValue().code));
        break;
      case op.alias:
        values.set(reader.word(), frame.readValue());
        break;
      case op.errorIs: {
        const result = reader.word();
        const error = frame.readValue();
        values.set(result, error.identity === reader.text());
        break;
      }
      case op.errorMatch: {
        const result = reader.word();
        const errors = frame.readValue();
        const types = reader.items(() => reader.text());
        values.set(result, matchErrors(errors, types, reader.byte() === 1));
        break;
      }
      case op.errorIndex: {
        const result = reader.word();
        const errors = frame.readValue();
        values.set(result, errors[reader.word()]);
        break;
      }
      case op.errorRest: {
        const result = reader.word();
        const errors = frame.readValue();
        values.set(result, errors.slice(reader.word()));
        break;
      }
      case op.throw: {
        const error = frame.readValue();
        const location = readLocation(reader);
        if (error.fields[2].variant === 0) error.fields[2] = location;
        frame.raise([error], routes);
        break;
      }
      case op.rethrow: {
        const errors = frame.readValue();
        const selected = reader.items(() => errors[reader.word()]);
        const tail = reader.word();
        frame.raise(
          tail === none ? selected : selected.concat(errors.slice(tail)),
          routes,
        );
        break;
      }
      case op.panic:
        frame.raise([new Error("panic: " + frame.readValue())], routes);
        break;
      case op.construct: {
        const result = reader.word();
        const variant = reader.word();
        values.set(result, {
          variant: variant === none ? undefined : variant,
          fields: frame.readValues(),
        });
        break;
      }
      case op.field: {
        const result = reader.word();
        const record = frame.readValue();
        values.set(result, record.fields[reader.word()]);
        break;
      }
      case op.storeField: {
        const record = frame.readValue();
        const field = reader.word();
        record.fields[field] = frame.readValue();
        break;
      }
      case op.updateField: {
        const result = reader.word();
        const record = frame.readValue();
        const fields = record.fields.slice();
        const field = reader.word();
        fields[field] = frame.readValue();
        values.set(result, { variant: record.variant, fields });
        break;
      }
      case op.list:
        values.set(reader.word(), frame.readValues());
        break;
      case op.map:
        values.set(reader.word(), RinzuMap.literal(frame.readValues()));
        break;
      case op.text: {
        const result = reader.word();
        const operation = reader.byte();
        const args = frame.readValues();
        try {
          values.set(result, textOperation(operation, args));
        } catch (error) {
          if (error instanceof Error) throw error;
          frame.raise([error], routes);
        }
        break;
      }
      case op.collection:
        values.set(
          reader.word(),
          collection(reader.byte(), frame.readValues()),
        );
        break;
      case op.listElement: {
        const result = reader.word();
        const list = frame.readValue();
        values.set(result, list[Number(frame.readValue())]);
        break;
      }
      case op.length: {
        const result = reader.word();
        const value = frame.readValue();
        values.set(result, BigInt(length(value, reader.byte())));
        break;
      }
      case op.goto: {
        const target = reader.word();
        const chain = reader.items(() => reader.word());
        const cleanup = reader.word();
        frame.jump(frame.flow.goto(frame.block, target, chain, cleanup));
        break;
      }
      case op.branch: {
        const condition = frame.readValue();
        const thenTarget = reader.word();
        const elseTarget = reader.word();
        frame.jump(condition ? thenTarget : elseTarget);
        break;
      }
      case op.switch: {
        const { variant } = frame.readValue();
        const count = reader.word();
        let target;
        for (let index = 0; index < count; index++) {
          const tag = reader.word();
          const block = reader.word();
          if (tag === variant) {
            target = block;
            break;
          }
        }
        frame.jump(target);
        break;
      }
      case op.return: {
        const id = reader.word();
        const value = id === none ? undefined : values.get(id);
        const chain = reader.items(() => reader.word());
        const { flow, block } = frame;
        if (chain.length && flow.returning?.block !== block) {
          flow.returning = { block, value };
          frame.jump(flow.follow(chain, block));
        } else {
          completion = {
            failure: flow.pending,
            value: flow.returning ? flow.returning.value : value,
          };
        }
        break;
      }
      case op.fail:
        completion = {
          failure: frame.flow.pending ?? [new Error("Rinzu program failed")],
        };
        break;
      case op.unreachable:
        throw new Error("Reached an unreachable Rinzu IR block");
      default:
        throw new Error("Unknown Rinzu IR instruction");
    }
    if (completion) {
      const { failure, value } = completion;
      const caller = callers.pop();
      if (!caller) return completion;
      frame = caller.frame;
      if (failure) frame.raise(failure, caller.routes);
      else frame.values.set(caller.result, value);
    }
  }
}
