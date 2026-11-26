import { exec } from "@here.build/arrival";
import Handlebars from "handlebars";
import { describe, expect, it } from "vitest";

import {
  arrivalLoaderCapability,
  loaderFromResolver,
  resolveRequireType,
  type ExtensionHandler,
  type Loader,
} from "../../index.js";
import { arrivalHandlebarsCapability } from "../../handlebars/index.js";
import { arrivalTomlCapability } from "../../toml/index.js";
import { arrivalYamlCapability } from "../../yaml/index.js";

const files = (table: Record<string, string>) =>
  loaderFromResolver((p) => {
    const hit = table[p];
    if (hit === undefined) throw new Error(`missing: ${p}`);
    return hit;
  });

describe("Audit 12.1: arrival-modules yaml/toml vs json require parity", () => {
  it("positive: require .json yields Scheme proper list / nil", async () => {
    const [isList, isNull] = await exec(`(list? (require "a.json")) (null? (require "empty.json"))`, {
      capabilities: [arrivalLoaderCapability],
      config: { loader: files({ "a.json": "[1, 2]", "empty.json": "[]" }) },
    });
    expect(isList).toBe(true);
    expect(isNull).toBe(true);
  });

  it("negative: require .yaml should produce Scheme proper list / nil like .json", async () => {
    const [isList, isNull] = await exec(`(list? (require "a.yaml")) (null? (require "empty.yaml"))`, {
      capabilities: [arrivalYamlCapability],
      config: { loader: files({ "a.yaml": "- 1\n- 2\n", "empty.yaml": "[]\n" }) },
    });
    expect(isList).toBe(true);
    expect(isNull).toBe(true);
  });

  it("negative: require .toml should normalize TomlDate to ISO string via normalizeToJson", async () => {
    const [dt] = await exec(`(:dt (require "a.toml"))`, {
      capabilities: [arrivalTomlCapability],
      config: { loader: files({ "a.toml": "dt = 1979-05-27T07:32:00Z\n" }) },
    });
    expect(typeof dt).toBe("string");
  });
});

describe("Audit 12.2: Handlebars template-analyze nested field validation & template sealing", () => {
  it("positive: top-level missing field user.name is rejected by Handlebars validateShape", async () => {
    await expect(
      exec(`(define t (require "t.hbs")) (t {:user {}})`, {
        capabilities: [arrivalHandlebarsCapability],
        config: { loader: files({ "t.hbs": "Hi {{user.name}}" }) },
      }),
    ).rejects.toThrow(/user\.name|missing/i);
  });

  it("negative: {{#each items}}{{name}}{{/each}} should reject array items missing 'name'", async () => {
    await expect(
      exec(`(define t (require "each.hbs")) (t (dict :items (list (dict :wrong 1))))`, {
        capabilities: [arrivalHandlebarsCapability],
        config: { loader: files({ "each.hbs": "{{#each items}}{{name}}{{/each}}" }) },
      }),
    ).rejects.toThrow(/name|missing/i);
  });

  it("negative: {{#with a.b}}{{c}}{{/with}} should reject missing nested 'c'", async () => {
    await expect(
      exec(`(define t (require "with.hbs")) (t (dict :a (dict :b (dict))))`, {
        capabilities: [arrivalHandlebarsCapability],
        config: { loader: files({ "with.hbs": "{{#with a.b}}{{c}}{{/with}}" }) },
      }),
    ).rejects.toThrow(/a\.b\.c|missing/i);
  });

  it("negative: (handlebars/parse ...) should return an opaque branded handle that refuses :info access", async () => {
    await expect(
      exec(`(define t (handlebars/parse "hi {{x}}")) (:info t)`, {
        capabilities: [arrivalHandlebarsCapability],
      }),
    ).rejects.toThrow(/opaque|field|unsupported|type/i);
  });

  it("negative: require .toml produces Scheme proper list / nil and nested ADict like .json", async () => {
    const [, isList, isEmptyNil, nestedX] = await exec(
      `(define cfg (require "a.toml")) (list? (:items cfg)) (null? (:empty cfg)) (:x (:nested cfg))`,
      {
        capabilities: [arrivalTomlCapability],
        config: { loader: files({ "a.toml": "items = [1, 2]\nempty = []\n[nested]\nx = 1\n" }) },
      },
    );
    expect([isList, isEmptyNil, nestedX]).toEqual([true, true, 1]);
  });

  it("negative: require empty .yaml resolves to nil without JSON.parse(undefined) crash", async () => {
    const [blankIsNull, commentIsNull] = await exec(`(null? (require "blank.yaml")) (null? (require "comment.yaml"))`, {
      capabilities: [arrivalYamlCapability],
      config: { loader: files({ "blank.yaml": "", "comment.yaml": "# only a comment\n" }) },
    });
    expect(blankIsNull).toBe(true);
    expect(commentIsNull).toBe(true);
  });

  it("negative: Handlebars nested {{#each matrix}}{{#each this}}{{x}}{{/each}}{{/each}} and {{#each items}}{{#with meta}}{{tag}}{{/with}}{{/each}} reject missing nested fields", async () => {
    await expect(
      exec(`(define t (require "matrix.hbs")) (t {:matrix [[{:wrong 1}]]})`, {
        capabilities: [arrivalHandlebarsCapability],
        config: { loader: files({ "matrix.hbs": "{{#each matrix}}{{#each this}}{{x}}{{/each}}{{/each}}" }) },
      }),
    ).rejects.toThrow(/x|missing/i);

    await expect(
      exec(`(define t (require "nested.hbs")) (t (dict :items (list (dict :meta (dict :wrong 1)))))`, {
        capabilities: [arrivalHandlebarsCapability],
        config: { loader: files({ "nested.hbs": "{{#each items}}{{#with meta}}{{tag}}{{/with}}{{/each}}" }) },
      }),
    ).rejects.toThrow(/tag|missing/i);
  });

  it("negative: (handlebars/parse ...) refuses :render access and still round-trips through (handlebars/run ...)", async () => {
    await expect(
      exec(`(define t (handlebars/parse "Hi {{x}}")) (:render t)`, {
        capabilities: [arrivalHandlebarsCapability],
      }),
    ).rejects.toThrow(/opaque|field|unsupported|type/i);

    const [, rendered] = await exec(`(define t (handlebars/parse "Hi {{x}}")) (handlebars/run t {:x "Ada"})`, {
      capabilities: [arrivalHandlebarsCapability],
    });
    expect(rendered).toBe("Hi Ada");
  });

  it("negative: Handlebars rendering is isolated from global Handlebars.registerHelper mutation", async () => {
    Handlebars.registerHelper("auditShout", (v: unknown) => String(v).toUpperCase());
    try {
      await expect(
        exec(`(define t (require "helper.hbs")) (t (dict))`, {
          capabilities: [arrivalHandlebarsCapability],
          config: { loader: files({ "helper.hbs": '{{#auditShout "ada"}}ok{{/auditShout}}' }) },
        }),
      ).rejects.toThrow(/Missing helper|auditShout/i);
    } finally {
      Handlebars.unregisterHelper("auditShout");
    }
  });
});

describe("Audit 12.3: arrival-modules concurrency & YAML/TOML resolveRequireType", () => {
  it("negative: concurrent (map (lambda (p) (require p)) ...) across different directories resolves relative requires per-branch without dirStack race or false cycle", async () => {
    const delayed: Record<string, { body: string; delayMs: number }> = {
      "dir-a/a.scm": {
        body: `(require "../shared.scm") (require "slow.json") (define res-a (require "sub.json"))`,
        delayMs: 2,
      },
      "dir-a/slow.json": { body: `{"step": 1}`, delayMs: 40 },
      "dir-a/sub.json": { body: `{"from": "a"}`, delayMs: 2 },
      "dir-b/b.scm": {
        body: `(require "../shared.scm") (require "fast.json") (define res-b (require "sub.json"))`,
        delayMs: 1,
      },
      "dir-b/fast.json": { body: `{"step": 2}`, delayMs: 5 },
      "dir-b/sub.json": { body: `{"from": "b"}`, delayMs: 1 },
      "shared.scm": { body: `(define shared-val (require "shared-data.json"))`, delayMs: 15 },
      "shared-data.json": { body: `{"tag": "shared"}`, delayMs: 15 },
    };
    const asyncLoader = loaderFromResolver(async (p) => {
      const entry = delayed[p];
      if (!entry) throw new Error(`missing: ${p}`);
      await new Promise((resolve) => setTimeout(resolve, entry.delayMs));
      return entry.body;
    });
    const [res] = await exec(
      `(map (lambda (p)
              (if (string=? p "dir-a/a.scm")
                  (begin (require p) (:from res-a))
                  (begin (require p) (:from res-b))))
            '("dir-a/a.scm" "dir-b/b.scm"))`,
      {
        capabilities: [arrivalLoaderCapability],
        config: { loader: asyncLoader },
      },
    );
    expect(res).toEqual(["a", "b"]);
  });

  it("negative: resolveRequireType synthesizes TS shapes for .yaml/.yml and .toml via exported extension handlers", async () => {
    const yamlMod = (await import("../../yaml/index.js")) as { yamlExtensionHandler?: ExtensionHandler };
    const tomlMod = (await import("../../toml/index.js")) as { tomlExtensionHandler?: ExtensionHandler };
    expect(yamlMod.yamlExtensionHandler).toBeDefined();
    expect(tomlMod.tomlExtensionHandler).toBeDefined();
    const base = loaderFromResolver(() => "");
    const custom: Loader = {
      ...base,
      resolvers: new Map(base.resolvers)
        .set(".yaml", yamlMod.yamlExtensionHandler!)
        .set(".yml", yamlMod.yamlExtensionHandler!)
        .set(".toml", tomlMod.tomlExtensionHandler!),
    };
    expect(resolveRequireType(custom, "a.yaml", "name: Ada\nitems: [1, 2]\n")).toBe(
      `{ "name": string; "items": List<number> }`,
    );
    expect(resolveRequireType(custom, "a.yml", "ok: true\n")).toBe(`{ "ok": boolean }`);
    expect(resolveRequireType(custom, "a.toml", 'dt = 1979-05-27T07:32:00Z\ntags = ["a"]\n')).toBe(
      `{ "dt": string; "tags": List<string> }`,
    );
  });
});
