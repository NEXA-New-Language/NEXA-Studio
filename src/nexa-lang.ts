// CodeMirror language support for NEXA (v1.7 + enum).
// A simple stream tokenizer: keywords, builtins, types, numbers,
// strings (with escapes), line comments, operators.

import { StreamLanguage } from "@codemirror/language";

const keywords = new Set([
  "let", "var", "const", "action", "import", "struct", "enum", "match",
  "if", "else", "while", "repeat", "return", "app", "state",
  "and", "or", "not", "true", "false",
]);

const builtins = new Set([
  "print", "assert", "len", "append", "remove_at",
  "http_get", "http_post", "http_status",
  "http_get_headers", "http_post_headers",
  "now", "today", "format_datetime",
  "json_escape", "json_has",
  "json_get_string", "json_get_int", "json_get_float", "json_get_bool",
  "save_text", "load_text", "split",
]);

const types = new Set(["Int", "Float", "String", "Bool", "Void"]);

// Declarative UI vocabulary (app / Window / widgets).
const uiWords = new Set([
  "Window", "Column", "Row", "Text", "Button", "TextField", "Checkbox",
  "ForEach", "Tabs", "Scroll", "title", "size", "spacing", "padding",
  "color", "font_size", "bold", "on_click", "on_change",
]);

export const nexaLanguage = StreamLanguage.define({
  name: "nexa",
  token(stream) {
    if (stream.eatSpace()) return null;
    // Line comment: // to end of line.
    if (stream.match("//")) {
      stream.skipToEnd();
      return "comment";
    }
    // String: "..." with \n \t \r \\ \" escapes.
    if (stream.match('"')) {
      let escaped = false;
      while (!stream.eol()) {
        const ch = stream.next();
        if (escaped) {
          escaped = false;
        } else if (ch === "\\") {
          escaped = true;
        } else if (ch === '"') {
          break;
        }
      }
      return "string";
    }
    // Number: 123, 3.14
    if (stream.match(/^[0-9]+(\.[0-9]+)?/)) return "number";
    // Identifier / keyword / builtin / type.
    if (stream.match(/^[A-Za-z_][A-Za-z0-9_]*/)) {
      const word = stream.current();
      if (keywords.has(word)) return "keyword";
      if (builtins.has(word)) return "builtin";
      if (uiWords.has(word)) return "keyword";
      if (types.has(word)) return "typeName";
      // A capitalized word followed by { is a struct literal.
      if (/^[A-Z]/.test(word)) return "typeName";
      return "variableName";
    }
    // Operators and punctuation.
    if (stream.match(/^(==|!=|<=|>=|\+|-|\*|\/|%|=|<|>)/)) return "operator";
    stream.next();
    return "punctuation";
  },
});
