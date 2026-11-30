// Built-in NEXA sample programs shown in the Studio sidebar.

export interface Sample {
  name: string;
  file: string;
  code: string;
}

export const SAMPLES: Sample[] = [
  {
    name: "Hello, World",
    file: "hello.nexa",
    code: `print("Hello, NEXA!")
print(1 + 2 * 3)
`,
  },
  {
    name: "Fibonacci",
    file: "fib.nexa",
    code: `action fib(n) {
    if n < 2 {
        return n
    }
    return fib(n - 1) + fib(n - 2)
}

print(fib(10))
print(fib(20))
`,
  },
  {
    name: "Arrays & Loops",
    file: "arrays.nexa",
    code: `let scores = [10, 20, 30, 40, 50]
let total = 0
let i = 0
while i < len(scores) {
    total = total + scores[i]
    i = i + 1
}

print(total)
print(len(scores))
`,
  },
  {
    name: "Structs",
    file: "structs.nexa",
    code: `struct Point {
    x: Int
    y: Int
}

let p = Point { x: 3, y: 4 }
print(p.x)
print(p.y)

let q = p
q.x = 10
print(p.x)
`,
  },
  {
    name: "Counter (UI)",
    file: "ui_counter.nexa",
    code: `app {
    title("Counter")
    size(320, 200)

    state count = 0

    Text(count)
    Button("Increment") {
        on_click {
            count = count + 1
        }
    }
}
`,
  },
];
