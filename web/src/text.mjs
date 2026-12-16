import { createError, option } from "./errors.mjs";
import { textOp } from "./wire.mjs";

function space(c) {
  return c === 32 || (c >= 9 && c <= 13);
}

export function textOperation(operation, [input, argument]) {
  switch (operation) {
    case textOp.count: {
      if (!argument.length) return 0n;
      let count = 0;
      let start = 0;
      while ((start = input.indexOf(argument, start)) !== -1) {
        count++;
        start += argument.length;
      }
      return BigInt(count);
    }
    case textOp.afterLast: {
      const index = argument.length ? input.lastIndexOf(argument) : -1;
      return index < 0 ? input : input.slice(index + argument.length);
    }
    case textOp.repeat: {
      if (!input.length || argument <= 0n) return "";
      if (
        argument > 0x7fffffffn &&
        argument * BigInt(new TextEncoder().encode(input).length) >
          0x7fffffffffffffffn
      )
        throw createError(203n, "repeated string too long");
      return input.repeat(Number(argument));
    }
    case textOp.isEmpty:
      return input.length === 0;
    case textOp.contains:
      return input.includes(argument);
    case textOp.startsWith:
      return input.startsWith(argument);
    case textOp.endsWith:
      return input.endsWith(argument);
    case textOp.containsAny:
    case textOp.allIn: {
      const any = operation === textOp.containsAny;
      if (!input.length) return !any;
      if (!argument.length) return false;
      const members = new Set(argument);
      for (const scalar of input) {
        if (members.has(scalar) === any) return any;
      }
      return !any;
    }
    case textOp.lowerAscii:
      return input.replace(/[A-Z]/g, (c) => c.toLowerCase());
    case textOp.upperAscii:
      return input.replace(/[a-z]/g, (c) => c.toUpperCase());
    case textOp.trimAscii: {
      let start = 0;
      let end = input.length;
      while (start < end && space(input.charCodeAt(start))) start++;
      while (start < end && space(input.charCodeAt(end - 1))) end--;
      return input.slice(start, end);
    }
    case textOp.join:
      return input.join(argument);
    case textOp.tryParseInt: {
      // Bound the BigInt conversion even for long strings with leading zeros.
      const match = /^([+-]?)0*([0-9]{1,19})$/.exec(input);
      if (!match) return option();
      const value = BigInt(match[1] + match[2]);
      return option(BigInt.asIntN(64, value) === value ? value : undefined);
    }
    default:
      throw new Error("Unknown Rinzu text operation");
  }
}
