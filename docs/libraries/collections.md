# Collection API reference

Import `rinzu.list` or `rinzu.map` and qualify calls with the module name. Collection types are spelled `List<T>` and `Map<K,V>`. Map keys satisfy `Key`.

## rinzu.list

| Function                                             | Result                                                                              |
| ---------------------------------------------------- | ----------------------------------------------------------------------------------- |
| `rinzu.list.length(List<T>)`                         | `Int`                                                                               |
| `rinzu.list.isEmpty(List<T>)`                        | Whether the list has no elements                                                    |
| `rinzu.list.first(List<T>)` / `last(List<T>)`        | `Option<T>`. Both return `None` for an empty list                                   |
| `rinzu.list.contains(List<T>, T)`                    | Whether an equal element exists                                                     |
| `rinzu.list.indexOf(List<T>, T)`                     | First equal element's zero-based index as `Option<Int>`                             |
| `rinzu.list.count(List<T>, T)`                       | Number of equal elements as `Int`                                                   |
| `rinzu.list.findIndex(List<T>, fn (T) -> Bool)`      | First matching index as `Option<Int>`                                               |
| `rinzu.list.countWhere(List<T>, fn (T) -> Bool)`     | Number of matching elements as `Int`                                                |
| `rinzu.list.take(List<T>, Int)`                      | Prefix of at most the given length. Nonpositive limits give an empty list           |
| `rinzu.list.drop(List<T>, Int)`                      | Suffix after skipping at most the given count. Nonpositive counts keep all elements |
| `rinzu.list.frequencies(List<K>)`                    | `Map<K, Int>` of occurrence counts in first-seen key order                          |
| `rinzu.list.get(List<T>, Int)`                       | `Option<T>`                                                                         |
| `rinzu.list.at(List<T>, Int)`                        | Element at a zero-based index. Throws error 1 for an invalid index                  |
| `rinzu.list.generate(Int, fn (Int) -> T)`            | Build a list from ascending indices, empty for nonpositive counts                   |
| `rinzu.list.sorted(List<Int> or List<Float>)`        | Return values in ascending order, leaving the input unchanged                       |
| `rinzu.list.append(List<T>, T)`                      | `List<T>`                                                                           |
| `rinzu.list.set(List<T>, Int, T)`                    | `Option<List<T>>`                                                                   |
| `rinzu.list.remove(List<T>, Int)`                    | `Option<List<T>>`                                                                   |
| `rinzu.list.map(List<T>, fn (T) -> U)`               | `List<U>` in input order                                                            |
| `rinzu.list.mapIndexed(List<T>, fn (Int, T) -> U)`   | Transform each zero-based index and element into a `List<U>`                        |
| `rinzu.list.filterMap(List<T>, fn (T) -> Option<U>)` | Keep the values inside `Some` in input order and skip `None`                        |
| `rinzu.list.filter(List<T>, fn (T) -> Bool)`         | Matching elements in input order                                                    |
| `rinzu.list.concatAll(List<List<T>>)`                | `List<T>` in part and element order                                                 |
| `rinzu.list.fold(List<T>, A, fn (A, T) -> A)`        | Accumulated result. An empty input returns the initial value                        |
| `rinzu.list.find(List<T>, fn (T) -> Bool)`           | First matching element as `Some`, or `None`                                         |
| `rinzu.list.any(List<T>, fn (T) -> Bool)`            | Whether any element matches. An empty input returns `false`                         |
| `rinzu.list.all(List<T>, fn (T) -> Bool)`            | Whether every element matches. An empty input returns `true`                        |

`generate` reserves space once and calls the initializer once per index.
`sorted` uses integer order or IEEE 754 total order for floats, including
negative zero before positive zero. An ordered input can be reused.

`take` and `drop` copy only the retained range and reuse an unchanged list.
Use `drop(entries, n)` to evict a prefix in one operation. `mapIndexed`
reserves the output size up front. `filterMap` runs the callback once per
element and grows a single result buffer.

`contains`, `indexOf` and `count` require `T: Equality`. Both index queries
return `None` on a miss. `contains`, `indexOf` and `findIndex` stop as soon
as they find a match. `frequencies` requires `K: Key` and builds a single
hash index as it traverses the input. For numeric totals see
[`rinzu.int.sum` and `rinzu.float.sum`](core.md#numeric-operations).

```rinzu-test
import rinzu.core;
import rinzu.list as list;
import rinzu.map as map;

fn main() {
    let words = ["red", "blue", "red"];
    let counts = list.frequencies(words);
    if map.get(counts, "red") != Option<Int>.Some(value: 2) {
        rinzu.core.panic("unexpected count");
    }
    if list.take(map.keys(counts), 1) != ["red"] {
        rinzu.core.panic("unexpected order");
    }
}
```

Negative and out-of-range indices return `Option.None`. Updates preserve existing snapshots. List callbacks run synchronously, once per visited element, from the start of the input. `fold` passes the accumulator first and the element second. `find` and `any` stop at the first match, and `all` stops at the first nonmatch. A callback Error propagates immediately with its original failure information.

## rinzu.collections

Import `rinzu.collections` for mutable indexed storage. Copies of a class
reference share the same storage. Negative sizes and invalid indices
raise error 1.

- `Slots<T>.create(length, initial)` calls `initial(index)` once per slot.
  Use `length()`, `at(index)` and `put(index, value)` for constant-time access.
- `Ring<T>.create(capacity)` creates a bounded FIFO. `push(value)` grows
  storage as needed and returns false when full. `at(0)` reads the oldest
  value. `drop()` releases it and does nothing on an empty ring. `length()`
  reports the number of entries and `clear()` releases the backing slots.
  Reads and drops take constant time. Pushes take amortized constant time.

## rinzu.map

| Function                                          | Result                                              |
| ------------------------------------------------- | --------------------------------------------------- |
| `rinzu.map.length(Map<K,V>)`                      | `Int`                                               |
| `rinzu.map.isEmpty(Map<K,V>)`                     | Whether the map has no entries                      |
| `rinzu.map.containsKey(Map<K,V>, K)`              | Whether the key is present, regardless of its value |
| `rinzu.map.get(Map<K,V>, K)`                      | `Option<V>`                                         |
| `rinzu.map.insert(Map<K,V>, K, V)`                | `Map<K,V>`                                          |
| `rinzu.map.remove(Map<K,V>, K)`                   | `Map<K,V>`                                          |
| `rinzu.map.keys(Map<K,V>)`                        | `List<K>` in insertion order                        |
| `rinzu.map.entries(Map<K,V>)`                     | `List<{key: K, value: V}>` in insertion order       |
| `rinzu.map.fromList(List<T>, fn (T) -> K)`        | `Map<K,T>` in input order                           |
| `rinzu.map.fromEntries(List<{key: K, value: V}>)` | `Map<K,V>` in input order                           |

A missing key returns `Option.None` from `get` and leaves the contents unchanged after `remove`. `insert` replaces a matching value at its original position and appends a new key at the end. Removing and reinserting a key places it at the end. `entries` takes a shallow snapshot of each pair.

`fromList` invokes the key function synchronously in input order. It propagates callback Errors and checks for a duplicate immediately after each successful callback. Both bulk constructors throw `rinzu.map.DuplicateKey<K>` for the first duplicate. Its payload is `{key: K, firstIndex: Int, duplicateIndex: Int}`, with zero-based positions and the key from the duplicate entry.

## Length errors and construction

The maximum collection length is `9223372036854775807`. `rinzu.list.append` and `rinzu.list.concatAll` throw `rinzu.list.LengthOverflow` if the result would exceed that count. `rinzu.map.insert` throws `rinzu.map.LengthOverflow` when a new key would exceed the count. Both Errors carry `{currentLength: Int, addedLength: Int}`. In `concatAll`, these fields identify the running total and the first part that would overflow it.

Bulk operations build the output in a single pass over the elements, with a preliminary size check for `concatAll`. Map construction uses a hash index and compares keys on collisions. When the compiler can prove that the intermediate snapshots of an initially empty local are private to a synchronous loop, repeated `append` and `insert` use a growing buffer.

See [Lists and maps](../language/collections.md) for examples.
