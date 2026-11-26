// SRFI-26 — cut / cute (parameter specialization). Sole definition site (allSrfi).
//
// deps: [equality, exceptions, lists] — exceptions precedes lists for C3 ordering.
import { EnvCapability } from "../../common/capability.js";
import equality from "../r7rs/equality.js";
import exceptions from "../r7rs/exceptions.js";
import lists from "../r7rs/lists.js";

export default EnvCapability.define("scheme/srfi-26", {
  deps: [equality, exceptions, lists],
  symbols: (symbol) => ({
    cut: symbol.defineSyntax`cut: specialize parameters without currying (SRFI-26). \`<>\` is a positional slot, \`<...>\` a (final) rest slot — \`(cut f a <>)\` builds (lambda (g) (f a g)); \`(cut f <...>)\` builds (lambda (. g) (apply f g)).`(
      `(lambda items
         (if (null? items)
             (error "cut: expected at least one slot or expression")
             (let loop ((items items) (params '()) (call '()) (restp #f))
               (cond
                 ((null? items)
                  (if restp
                      \`(lambda ,(append (reverse params) restp) (apply ,@(reverse call) ,restp))
                      \`(lambda ,(reverse params) (,@(reverse call)))))
                 ((not (pair? items))
                  (error "cut: improper argument list" items))
                 ((and (symbol? (car items)) (equal? (symbol->string (car items)) "<>"))
                  (let ((g (gensym))) (loop (cdr items) (cons g params) (cons g call) restp)))
                 ((and (symbol? (car items)) (equal? (symbol->string (car items)) "<...>"))
                  (cond
                    (restp (error "cut: duplicate <...> placeholder"))
                    ((not (null? (cdr items))) (error "cut: <...> must appear in final position"))
                    ((null? call) (error "cut: missing procedure expression before <...>"))
                    (else (loop (cdr items) params call (gensym)))))
                 (else (loop (cdr items) params (cons (car items) call) restp))))))`,
      { macroAttribute: "opaque", hygienic: ["lambda", "apply"] },
    ),
    cute: symbol.defineSyntax`cute: like cut, but lifts every non-slot subexpression into a let so it evaluates EXACTLY ONCE at specialization time (SRFI-26's whole point: \`(cute f (expensive) <>)\` calls (expensive) once, not on every call).`(
      `(lambda items
         (if (null? items)
             (error "cute: expected at least one slot or expression")
             (let loop ((items items) (params '()) (call '()) (binds '()) (restp #f))
               (cond
                 ((null? items)
                  (let ((lam (if restp
                                 \`(lambda ,(append (reverse params) restp) (apply ,@(reverse call) ,restp))
                                 \`(lambda ,(reverse params) (,@(reverse call))))))
                    (if (null? binds) lam \`(let ,(reverse binds) ,lam))))
                 ((not (pair? items))
                  (error "cute: improper argument list" items))
                 ((and (symbol? (car items)) (equal? (symbol->string (car items)) "<>"))
                  (let ((g (gensym))) (loop (cdr items) (cons g params) (cons g call) binds restp)))
                 ((and (symbol? (car items)) (equal? (symbol->string (car items)) "<...>"))
                  (cond
                    (restp (error "cute: duplicate <...> placeholder"))
                    ((not (null? (cdr items))) (error "cute: <...> must appear in final position"))
                    ((null? call) (error "cute: missing procedure expression before <...>"))
                    (else (loop (cdr items) params call binds (gensym)))))
                 (else (let ((t (gensym))) (loop (cdr items) params (cons t call) (cons (list t (car items)) binds) restp)))))))`,
      { macroAttribute: "opaque", hygienic: ["lambda", "apply", "let"] },
    ),
  }),
});
