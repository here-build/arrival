import { defineConfig } from "vitest/config";

const VISUAL_TESTS = [
  "src/__tests__/graph-view.test.tsx",
  "src/__tests__/execution-graph-sigma.ui.test.tsx",
  "src/__tests__/preview.test.ts",
];

// Whitelist, never an exclude list: `logic` runs headless Node graph/progress suites;
// `visual` runs React/DOM component and preview tests in jsdom.
export default defineConfig({
  test: {
    projects: [
      {
        test: {
          name: "logic",
          globals: true,
          environment: "node",
          testTimeout: 20_000,
          include: ["src/__tests__/**/*.test.{ts,tsx}"],
          exclude: VISUAL_TESTS,
        },
      },
      {
        test: {
          name: "visual",
          globals: true,
          environment: "jsdom",
          testTimeout: 20_000,
          include: VISUAL_TESTS,
        },
      },
    ],
  },
});
