class Registry<T> {
  [k: string]: any;
  count: number = 0;
  add(key: string, value: T): this {
    this[key] = value;
    this.count++;
    return this;
  }
  get(key: string): any {
    return this[key];
  }
  has(key: string): boolean {
    return key in this;
  }
  names(): string[] {
    return Object.keys(this).filter((name) => name !== "count");
  }
}

class Strings { [k: string]: string; }
class Mid extends Strings { label: string = "mid"; }
class Leaf extends Mid { extra: string = "leaf"; }

class Cell { v: number = 0; }
class Grid { [k: string]: Cell; }

function fill(target: Strings, keys: string[]): void {
  for (const key of keys) {
    target[key] = key.toUpperCase();
  }
}

function total(source: { [k: string]: number }): number {
  let sum = 0;
  for (const key of Object.keys(source)) sum += source[key];
  return sum;
}

function main(): void {
  const registry = new Registry<number>();
  registry.add("a", 1).add("b", 2);
  console.log(registry.get("a"), registry.get("zz"), registry.has("b"), registry.has("c"), registry.names(), registry.count);
  console.log(JSON.stringify(registry), registry);

  const leaf = new Leaf();
  fill(leaf, ["x", "y"]);
  leaf["z"] = "zed";
  console.log(JSON.stringify(leaf), Object.keys(leaf), leaf.label, leaf.extra, leaf["x"], leaf);

  const grid = new Grid();
  const cell = new Cell();
  cell.v = 3;
  grid["origin"] = cell;
  grid["other"] = new Cell();
  grid["other"].v = 9;
  console.log(JSON.stringify(grid), grid["origin"].v, grid["other"].v, Object.keys(grid));

  const scores: { [k: string]: number } = { a: 1, b: 2 };
  scores["c"] = 3;
  console.log(total(scores), Object.entries(scores));

  const list = [new Strings(), new Strings()];
  list[0]["a"] = "first";
  list[1]["b"] = "second";
  console.log(list, JSON.stringify(list), { nested: list[0] });
  const copy = { ...list[0], extra: 1 };
  console.log(copy, Object.entries(list[1]));
}
