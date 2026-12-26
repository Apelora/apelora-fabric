import js from "@eslint/js";
import globals from "globals";
import tseslint from "typescript-eslint";
import reactHooks from "eslint-plugin-react-hooks";

export default tseslint.config(
  { ignores: [".claude/**", "**/dist/**", "**/node_modules/**", "target/**", "test-results/**", "playwright-report/**", ".playwright-mcp/**", ".agents/**", "packages/assembly-model/schema/**"] },
  js.configs.recommended,
  ...tseslint.configs.recommended,
  {
    files: ["**/*.{ts,tsx}"],
    languageOptions: { globals: { ...globals.browser, ...globals.node } },
    plugins: { "react-hooks": reactHooks },
    rules: {
      "react-hooks/rules-of-hooks": "error",
      "react-hooks/exhaustive-deps": "warn",
      // `/x+$/` tries again from every x of a long run: seconds of a frozen page on untrusted text.
      "no-restricted-syntax": ["error", {
        selector: String.raw`Literal[regex.pattern=/(^|\u007C)(\\.|\[[^\]]+\]|[^\\\]])[+*]\$/]`,
        message: "Trimming a repeated character with /x+$/ is slow on a long run of it. Use a loop, such as withoutEndSlashes.",
      }],
      "@typescript-eslint/no-unused-vars": ["error", { argsIgnorePattern: "^_", varsIgnorePattern: "^_" }],
    },
  },
);
