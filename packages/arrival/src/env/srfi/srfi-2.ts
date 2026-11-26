// SRFI-2 — and-let*. Sole definition site (base-packs via allSrfi).
//
// Claws are FORMALS position, not expression space → `macroAttribute: "binder"`
// (honest classification; firewalled like opaque until a binding-aware walker lands).
//
// `symbol.defineSyntax` binds a Macro directly (define-bake Pass 2) — works in
// sandboxed and main env alike (no scheme define-syntax special-form parse needed).
//
// deps: [equality, exceptions] — transformer body calls null?/pair?/symbol? and error.
import { EnvCapability } from "../../common/capability.js";
import equality from "../r7rs/equality.js";
import exceptions from "../r7rs/exceptions.js";

export default EnvCapability.define("scheme/srfi-2", {
  deps: [equality, exceptions],
  symbols: (symbol) => ({
    "and-let*":
      symbol.defineSyntax`and-let*: sequential AND with binding (SRFI-2). Claw (var expr) binds+tests var; claw (expr) is a bare guard; a bare symbol tests itself. Any #f short-circuits the whole form to #f; otherwise the value is the body (or the last claw's value / #t when there is no body).`(
        `(lambda (claws . body)
           (cond
             ((null? claws)
              (if (null? body) #t \`(begin ,@body)))
             ((not (pair? claws))
              (error "and-let*: expected list of claws" claws))
             (else
              (let ((claw (car claws))
                    (rest (cdr claws)))
                (let ((valid-var (and (pair? claw) (symbol? (car claw)) (pair? (cdr claw)) (null? (cdr (cdr claw)))))
                      (valid-expr (and (pair? claw) (null? (cdr claw))))
                      (valid-sym (symbol? claw)))
                  (cond
                    ((and (null? rest) (null? body))
                     (cond
                       (valid-var \`(let ((,(car claw) ,(cadr claw))) ,(car claw)))
                       (valid-expr (car claw))
                       (valid-sym claw)
                       (else (error "and-let*: invalid claw" claw))))
                    (valid-var
                     \`(let ((,(car claw) ,(cadr claw)))
                        (if ,(car claw) (and-let* ,rest ,@body) #f)))
                    (valid-expr
                     \`(if ,(car claw) (and-let* ,rest ,@body) #f))
                    (valid-sym
                     \`(if ,claw (and-let* ,rest ,@body) #f))
                    (else (error "and-let*: invalid claw" claw))))))))`,
        { macroAttribute: "binder", hygienic: ["begin", "let", "if", "and-let*"] },
      ),
  }),
});
