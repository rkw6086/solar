import CodeMirror from "@uiw/react-codemirror";
import { json, jsonParseLinter } from "@codemirror/lang-json";
import { linter } from "@codemirror/lint";

const extensions = [json(), linter(jsonParseLinter())];

export default function McpJsonEditor({ value, onChange, disabled = false }: {
  value: string;
  onChange: (value: string) => void;
  disabled?: boolean;
}) {
  return <div className="mcp-json-editor" aria-label="MCP server JSON configuration">
    <CodeMirror value={value} onChange={onChange} extensions={extensions} theme="dark"
      minHeight="260px" maxHeight="440px" editable={!disabled} readOnly={disabled}
      basicSetup={{ lineNumbers: true, foldGutter: true, highlightActiveLine: true, autocompletion: false }}
      aria-label="MCP server JSON configuration" />
  </div>;
}
