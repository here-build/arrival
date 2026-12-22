// arrival/overridable — `define/overridable`: plain define PLUS validation whose value the
// execution environment MAY override. Exposing that surface (CLI, API props, notebook
// fields, tool-call args) is the ENVIRONMENT'S job — this capability sees only
// `configuration.params` (its slice of the shared config bag).
//
// Runtime verb `overridable/resolve` (rosetta); macro is ergonomics:
//     (define/overridable city (s/string) "Berlin")
//       ⇒ (define city (overridable/resolve 'city (s/string) "Berlin"))
// Host override wins over in-form default; EITHER WAY type-lowers and parses — bad
// DEFAULT throws as loud as bad OVERRIDE. Direct call is fine: only reads OWN params.
//
// `type` is any s/* expression — same `tagToJsonSchema` + `z.fromJSONSchema` as wire schema
// (deps on arrival/schema). NOT in BASE_PACKS: config-bearing, assembled fresh per run.

import { z } from "zod";

import { EnvCapability } from "../../common/capability.js";
import { rustStdlibImpl } from "../pack-helpers.js";
import { schemaCapability } from "../schema/schema.js";

export const overridableCapability = EnvCapability.define("arrival/overridable", {
  // config-less lower MUST succeed: a consumer assembling without params still gets the
  // capability, and every in-form default then fires, validated as an override would be.
  configuration: { params: z.record(z.string(), z.unknown()).default({}) },
  // s/* must be BOUND wherever overridable/resolve runs: define/overridable splices `type`
  // unquoted, so `(s/enum "a" "b")` is CALLED in the same env before the rosetta sees it.
  // Declaring the dep binds it wherever this capability is applied, root-set or not.
  deps: [schemaCapability],
  symbols: (symbol, sz) => ({
    "overridable/resolve":
      symbol.rosetta`overridable/resolve: resolves a parameter, preferring a host override over the form default (validated against the declared type)`(
        // `name` stays `sz.dynamic` (raw ASymbol), NOT `sz.symbol`: sz.symbol decodes to an
        // opaque host symbol whose toString is the wrapper description, not the bare name.
        // Errors name the binding via `.literal()`. The ONE legitimate rosetta `dynamic` use
        // in core — name/type/default cannot be typed (scheme-DSL type tags are arbitrarily
        // recursive raw scheme data, not a marshaled JS shape).
        {
          input: [sz.dynamic, sz.dynamic, sz.dynamic],
          output: [sz.pipe(sz.dynamic)],
          effectful: false,
          type: "(name: symbol, type: string|list, default: any): any",
        },
        rustStdlibImpl("overridable/resolve"),
      ),
    // macroAttribute "binder", not "expression"/"opaque": `name` is a FORMALS position spliced
    // only into `(define ,name …)`, never read as a value — walking it as expression space would
    // flag the binding target `unbound-symbol` on every legal program. Unlike cut/cute's "opaque"
    // placeholders (consumed positionally, never in output), `name` genuinely BINDS. type/default
    // ARE expression space, but with no per-argument binding-aware walker yet the whole call is
    // firewalled like "opaque"; "binder" is the honest classification for when that walker lands.
    "define/overridable":
      symbol.defineSyntax`define/overridable: like plain \`define\`, but the environment MAY override the value — a host-supplied param (via configuration.params) wins over the in-form default, and BOTH validate against the declared type — (define/overridable name type default)`(
        `(lambda (name type default)
           \`(define ,name (overridable/resolve ',name ,type ,default)))`,
        { macroAttribute: "binder", hygienic: ["define", "quote", "overridable/resolve"] },
      ),
  }),
});
