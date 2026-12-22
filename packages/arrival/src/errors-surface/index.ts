/**
 * `@here.build/arrival/errors` — public error-class barrel so external callers can
 * import and match any Arrival error with `instanceof`. Also re-exported at the
 * package root (`@here.build/arrival`).
 */
export {
  AliasTargetError,
  ArityMismatchError,
  ArrivalError,
  AssembleConfigConflictError,
  AssembleCycleError,
  AssembleLinearizationError,
  AssemblePackError,
  AssemblePackTimeoutError,
  AsyncCrossingError,
  BudgetExceededError,
  CacheClassShapeError,
  CodecFidelityError,
  ComparatorRequiredError,
  ComplexNumberError,
  ContractPurityError,
  ContractSealError,
  ContractSlotKindError,
  DefineForwardReferenceError,
  DefineLocalityError,
  EpochRefusalError,
  EvalError,
  ForeignProxyFreezeError,
  IngressBindingError,
  InteropAccessError,
  KeywordPairingError,
  LetrecUnassignedError,
  NoLensError,
  NotCallableError,
  OutputContractError,
  ParseError,
  PortabilityError,
  PreludeMembershipError,
  PurityError,
  R7RSError,
  R7RSReadError,
  RawCrossingError,
  RedefinitionError,
  RedundantCrossingError,
  RegionEscapeError,
  RegionIncompleteError,
  ReplayDivergenceError,
  ReplayRaise,
  ReplayScopeError,
  ResourceNotLiveError,
  RunContextBusyError,
  RunDisposedError,
  SchemaFieldShapeError,
  SpecialFormShapeError,
  SymbolKeyMismatchError,
  SyntaxRulesError,
  TaglessProtocolError,
  TraceBudgetError,
  UnboundVariableError,
  UnrecognizedCrossingError,
  Unterminated,
  VocabularyCapabilityConflictError,
  WireLocalityError,
  WorldFlipError,
  formatRunError,
  type ErrorClass,
} from "../errors.js";
export { DuplicateModuleLoadError } from "../single-load.js";
export { BurstDrainError } from "../run/effect-log.js";
export { ReadYourDeferredWriteError } from "../run/read-guard.js";
export { AmbientWindowError } from "../run/RunContext.js";
export {
  ResourcePathConflictError,
  ResourcePathDeclarationError,
  ResourcePathProducerError,
  ResourcePathRoleConflictError,
  ResourcePathShapeError,
} from "../run/resource-paths.js";
export { ExactOverflowError } from "../values/mint-numeric.js";
export { StaticValidationError } from "../static-validation/validate-program.js";
export { KwargsRejectionError } from "../common/kwargs-rejection.js";
