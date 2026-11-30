import { kind } from "./wire.mjs";
import { equal } from "./collections.mjs";

const integerWidth = [8, 16, 32, 64, 8, 16, 32, 64];
const floatBits = new DataView(new ArrayBuffer(8));

function fitsInteger(type, value) {
  const width = integerWidth[type];
  return (
    value ===
    (type < kind.u8
      ? BigInt.asIntN(width, value)
      : BigInt.asUintN(width, value))
  );
}

function arithmeticTrap() {
  return new Error("invalid or overflowing integer arithmetic");
}

function arithmeticResult(type, value) {
  if (type === kind.f32) return Math.fround(value);
  if (type === kind.f64 || fitsInteger(type, value)) return value;
  throw arithmeticTrap();
}

export function negate(type, value) {
  return arithmeticResult(type, -value);
}

export function arithmetic(type, operator, left, right) {
  if (type < kind.f32 && operator >= 3) {
    // Signed MIN / -1 and MIN % -1 both trap in the native scalar runtime.
    if (right === 0n || (right === -1n && !fitsInteger(type, -left))) {
      throw arithmeticTrap();
    }
  }
  let value;
  switch (operator) {
    case 0:
      value = left + right;
      break;
    case 1:
      value = left - right;
      break;
    case 2:
      value = left * right;
      break;
    case 3:
      value = left / right;
      break;
    case 4:
      value = left % right;
      break;
    default:
      throw new Error("Unknown Rinzu arithmetic operation");
  }
  return arithmeticResult(type, value);
}

export function compare(operator, left, right) {
  switch (operator) {
    case 0:
      return equal(left, right);
    case 1:
      return !equal(left, right);
    case 2:
      return left < right;
    case 3:
      return left <= right;
    case 4:
      return left > right;
    case 5:
      return left >= right;
    default:
      throw new Error("Unknown Rinzu comparison");
  }
}

function integerToFloat32(value) {
  const magnitude = value < 0n ? -value : value;
  const shift = magnitude.toString(2).length - 24;
  if (shift <= 0) return Number(value);

  // Round once at the f32 significand width. Conversion through f64 can round twice.
  const unit = 1n << BigInt(shift);
  const half = unit / 2n;
  const remainder = magnitude % unit;
  let significand = magnitude / unit;
  if (remainder > half || (remainder === half && significand % 2n !== 0n)) {
    significand++;
  }
  const rounded = Number(significand * unit);
  return value < 0n ? -rounded : rounded;
}

export function convert(type, value) {
  if (type < kind.f32) {
    if (typeof value === "number") {
      if (!Number.isInteger(value)) return undefined;
      value = BigInt(value);
    }
    return fitsInteger(type, value) ? value : undefined;
  }
  if (type === kind.f64) return Number(value);
  if (typeof value === "bigint") return integerToFloat32(value);
  const rounded = Math.fround(value);
  return Number.isFinite(value) && !Number.isFinite(rounded)
    ? undefined
    : rounded;
}

function halfway(value, rounded, decimalShift) {
  // Compare the exact f64 value with (rounded - 0.5) * 10^decimalShift.
  floatBits.setFloat64(0, value);
  const bits = floatBits.getBigUint64(0);
  const exponent = Number(bits >> 52n);
  const implicitBit = exponent === 0 ? 0n : 1n << 52n;
  const significand = (bits & ((1n << 52n) - 1n)) | implicitBit;
  const binaryShift = Math.max(exponent, 1) - 1075;
  let doubled = significand * 2n;
  let boundary = rounded * 2n - 1n;
  if (binaryShift >= 0) doubled <<= BigInt(binaryShift);
  else boundary <<= BigInt(-binaryShift);
  if (decimalShift >= 0) boundary *= 10n ** BigInt(decimalShift);
  else doubled *= 10n ** BigInt(-decimalShift);
  return doubled === boundary;
}

function displayFloat(value, precision) {
  if (Number.isNaN(value)) return "NaN";
  if (value === Infinity) return "inf";
  if (value === -Infinity) return "-inf";
  const sign = value < 0 || Object.is(value, -0) ? "-" : "";
  const magnitude = Math.abs(value);
  const [mantissa, exponentText] = magnitude
    .toExponential(precision - 1)
    .split("e");
  const exponent = Number(exponentText);
  let digits = mantissa.replace(".", "");
  // Match the native %.9g / %.17g display, including its ties-to-even rounding.
  const rounded = BigInt(digits);
  if (
    rounded % 2n !== 0n &&
    halfway(magnitude, rounded, exponent - precision + 1)
  ) {
    digits = String(rounded - 1n);
  }
  digits = digits.replace(/0+$/, "") || "0";
  if (exponent < -4 || exponent >= precision) {
    const fraction = digits.length > 1 ? "." + digits.slice(1) : "";
    const power =
      (exponent < 0 ? "-" : "+") + String(Math.abs(exponent)).padStart(2, "0");
    return sign + digits[0] + fraction + "e" + power;
  }
  if (exponent < 0) return sign + "0." + "0".repeat(-exponent - 1) + digits;
  const point = exponent + 1;
  const padded = digits.padEnd(point, "0");
  return sign + padded.slice(0, point) + "." + (padded.slice(point) || "0");
}

function displayBytes(bytes) {
  let text = 'b"';
  for (const byte of bytes) {
    const character = String.fromCharCode(byte);
    if (byte < 32 || byte >= 127)
      text += "\\x" + byte.toString(16).padStart(2, "0");
    else if (character === '"' || character === "\\") text += "\\" + character;
    else text += character;
  }
  return text + '"';
}

export function displayScalar(type, value) {
  switch (type) {
    case kind.unit:
      return "()";
    case kind.f32:
      return displayFloat(value, 9);
    case kind.f64:
      return displayFloat(value, 17);
    case kind.bytes:
      return displayBytes(value);
    default:
      return String(value);
  }
}
