import { defineConfig } from "vitest/config";

export default defineConfig({
  test: {
    projects: [
      {
        test: {
          name: "logic",
          globals: true,
          environment: "node",
          include: ["src/__tests__/**/*.test.ts"],
          exclude: ["src/__tests__/cli.test.ts"],
        },
      },
      {
        test: {
          name: "visual",
          globals: true,
          environment: "node",
          include: ["src/__tests__/**/*.test.tsx"],
        },
      },
      {
        test: {
          name: "e2e",
          globals: true,
          environment: "node",
          include: ["src/__tests__/cli.test.ts"],
          // Spawns the built CLI (`node dist/cli.js`) — keep fresh via globalSetup.
          globalSetup: "./vitest.global-setup.ts",
          testTimeout: 120_000,
        },
      },
    ],
  },
});
