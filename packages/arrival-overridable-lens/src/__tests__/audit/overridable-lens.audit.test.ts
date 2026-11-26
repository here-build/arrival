import { describe, expect, it } from "vitest";

import { foldSchemaTag } from "../../schema-fold.js";
import { extractOverridableForms } from "../../walk.js";

describe("Audit 13: arrival-overridable-lens static vs runtime parity", () => {
  it('positive: valid 3-arg (define/overridable x (s/string) "a") extracts and folds', async () => {
    const forms = await extractOverridableForms(`(define/overridable x (s/string) "a")`);
    expect(forms).toHaveLength(1);
    expect(foldSchemaTag(forms[0]!.typeNode)).toEqual({ ok: true, value: "string" });
  });

  it('negative: 4-arg (define/overridable x (s/string) "a" "extra") should be rejected like runtime', async () => {
    const forms = await extractOverridableForms(`(define/overridable x (s/string) "a" "extra")`);
    expect(forms).toEqual([]);
  });

  it("negative: bare numeric literal tag 42 must fold to { ok: false }", async () => {
    const forms = await extractOverridableForms(`(define/overridable x 42 42)`);
    expect(forms).toHaveLength(1);
    expect(foldSchemaTag(forms[0]!.typeNode)).toEqual({ ok: false });
  });

  it("negative: improper dotted tail in (s/array (s/string) . junk) must fold to { ok: false }", async () => {
    const forms = await extractOverridableForms(`(define/overridable x (s/array (s/string) . junk) (list))`);
    expect(forms).toHaveLength(1);
    expect(foldSchemaTag(forms[0]!.typeNode)).toEqual({ ok: false });
  });

  it("negative: non-field inside (s/object (s/string)) must fold to { ok: false }", async () => {
    const forms = await extractOverridableForms(`(define/overridable x (s/object (s/string)) (dict))`);
    expect(forms).toHaveLength(1);
    expect(foldSchemaTag(forms[0]!.typeNode)).toEqual({ ok: false });
  });
});
