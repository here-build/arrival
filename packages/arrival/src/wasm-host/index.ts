export {
  getArrivalWasmSync,
  initArrivalWasm,
  initArrivalWasmSync,
  isArrivalWasmReady,
  type EngineWasmApi,
} from "./engine-loader.js";

export {
  HostSlab,
  isHostHandleWire,
  type HostHandleKind,
  type HostHandlePayload,
  type HostHandleWire,
} from "./host-slab.js";

export {
  ValueExtension,
  getFacadeRecord,
  isMintedValueExtension,
  isWireExtendedValue,
  type DefinedValueExtension,
  type MintedValueExtension,
  type SigmaCodec,
  type ValueExtensionBaseCtor,
  type ValueExtensionBaseKind,
  type ValueExtensionFacadeCtor,
  type ValueExtensionPropagation,
  type ValueExtensionSpec,
  type WasmValueExtensionSpec,
  type WireExtendedValue,
} from "./value-extension.js";

export {
  RustEngineError,
  RustExecSession,
  decodeValueFromWasm,
  encodeValueForWasm,
  type CrossingLifecycleEventLite,
  type DegradedExtensionInfo,
  type DoorCategoryWire,
  type DoorSpecWire,
  type ExecOptions,
  type HostCapabilitySpecWire,
  type HostFnSpecWire,
  type RemoteCapabilitySpec,
  type RemoteHostFnDescriptor,
  type ReplayOutcome,
  type RustExecSessionOptions,
} from "./session.js";

export {
  buildSliceWasm,
  collapseMdlWasm,
  groundingVerdictFromSigmaWasm,
  stripBranchTrackSegmentsWasm,
  wireframeToFlowGraphWasm,
  type WasmCandidateBox,
  type WasmCollapseDecision,
  type WasmCollapseResult,
  type WasmFlowBoxType,
  type WasmFlowEdgeKind,
  type WasmFlowGraph,
  type WasmFlowGraphEdge,
  type WasmFlowGraphNode,
  type WasmFlowNodeKind,
  type WasmFlowNodeStatus,
  type WasmGroundingVerdict,
  type WasmSlice,
} from "./provenance-bridge.js";

export {
  isEngineRpcRequest,
  isEngineRpcResponse,
  isHostReverseRpcRequest,
  isHostReverseRpcResponse,
  type CreateSessionRpcPayload,
  type EngineRpcMethod,
  type EngineRpcRequest,
  type EngineRpcRequestMap,
  type EngineRpcResponse,
  type EngineRpcResponseMap,
  type HostReverseRpcRequest,
  type HostReverseRpcResponse,
  type MessagePortLike,
  type SerializedEngineError,
  type SharedWorkerScopeLike,
} from "./rpc-protocol.js";

export { attachArrivalSharedWorker, attachArrivalWorker, type AttachArrivalWorkerOptions } from "./worker.js";

export {
  connectArrivalWorker,
  type ArrivalWorkerClient,
  type ArrivalWorkerModelClient,
  type ArrivalWorkerSessionClient,
  type ArrivalWorkerSessionOptions,
} from "./client.js";
