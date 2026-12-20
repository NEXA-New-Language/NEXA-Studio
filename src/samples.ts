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
var total = 0
var i = 0
while i < len(scores) {
    total = total + scores[i]
    i = i + 1
}

print(total)
append(scores, 60)
print(len(scores))
print(scores[5])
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
    name: "Enum & Match",
    file: "enum.nexa",
    code: `enum Screen {
    List
    Detail
    Settings
}

action describe(screen) {
    match screen {
        List { return "the list" }
        Detail { return "the detail" }
        Settings { return "the settings" }
    }
    return "unknown"
}

var screen = Screen.List
print(screen)
print(screen == Screen.List)
print(describe(screen))
screen = Screen.Settings
print(describe(screen))
`,
  },
  {
    name: "HTTP & JSON",
    file: "http_json.nexa",
    code: `var body = http_get("https://example.com")
print(http_status())
print(len(body) > 0)

var text = "{\"name\":\"nexa\",\"version\":7}"
print(json_get_string(text, "name"))
print(json_get_int(text, "version"))
print(format_datetime(now()))
`,
  },
  {
    name: "Counter (UI)",
    file: "ui_counter.nexa",
    code: `enum Screen {
    List
    Detail
    Settings
}

app("Counter") {
    state count = 0
    state screen = Screen.List

    Window {
        title("Counter")
        size(420, 320)

        Column {
            spacing(12)
            padding(16)

            Text("Hello, NEXA!")
            Text(count)
            if screen == Screen.List {
                Text("List screen")
            } else {
                Text("Other screen")
            }

            Button("Increment") {
                on_click {
                    count = count + 1
                }
            }

            Button("Reset") {
                on_click {
                    count = 0
                    screen = Screen.Detail
                }
            }
        }
    }
}
`,
  },
];
