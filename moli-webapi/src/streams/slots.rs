pub(super) const READABLE_STREAM_QUEUE_SLOT: &str = "__moliReadableStreamQueue";
pub(super) const READABLE_STREAM_QUEUE_HEAD_SLOT: &str = "__moliReadableStreamQueueHead";
pub(super) const READABLE_STREAM_CLOSED_SLOT: &str = "__moliReadableStreamClosed";
pub(super) const READABLE_STREAM_ERROR_SLOT: &str = "__moliReadableStreamError";
pub(super) const READABLE_STREAM_LOCKED_SLOT: &str = "__moliReadableStreamLocked";
pub(super) const READABLE_STREAM_DISTURBED_SLOT: &str = "__moliReadableStreamDisturbed";
pub const READABLE_STREAM_HWM_SLOT: &str = "__moliReadableStreamHighWaterMark";
pub const READABLE_STREAM_CONTROLLER_SLOT: &str = "__moliReadableStreamController";
pub(super) const READABLE_STREAM_OWNING_SLOT: &str = "__moliReadableStreamOwning";
pub(super) const READABLE_STREAM_BYTE_STREAM_SLOT: &str = "__moliReadableStreamByteStream";
pub(super) const READABLE_BYTE_STREAM_AUTO_ALLOCATE_CHUNK_SIZE_SLOT: &str =
    "__moliReadableByteStreamAutoAllocateChunkSize";
pub(super) const READABLE_BYTE_STREAM_PENDING_PULL_INTOS_SLOT: &str =
    "__moliReadableByteStreamPendingPullIntos";
pub(super) const READABLE_BYTE_STREAM_BYOB_REQUEST_SLOT: &str =
    "__moliReadableByteStreamByobRequest";
pub(super) const READABLE_STREAM_PULL_STATE_SLOT: &str = "__moliReadableStreamPullState";
pub const READABLE_STREAM_CHILD_REALM_HANDLED_REJECTION_SLOT: &str =
    "__moliReadableStreamChildRealmHandledRejection";
pub const READABLE_STREAM_PENDING_READS_SLOT: &str = "__moliReadableStreamPendingReads";
pub(super) const READABLE_STREAM_PENDING_READ_PROMISE_SLOT: &str =
    "__moliReadableStreamPendingReadPromise";
pub(super) const READABLE_STREAM_PENDING_CLOSED_PROMISES_SLOT: &str =
    "__moliReadableStreamPendingClosedPromises";
pub(super) const READABLE_STREAM_PIPE_OWNER_SLOT: &str = "__moliReadableStreamPipeOwner";
pub(super) const READABLE_STREAM_TEE_STATE_SLOT: &str = "__moliReadableStreamTeeState";
pub(super) const READABLE_STREAM_READER_STREAM_SLOT: &str = "__moliReadableStreamReaderStream";
pub(super) const READABLE_STREAM_READER_CLOSED_PROMISE_SLOT: &str =
    "__moliReadableStreamReaderClosedPromise";
pub(super) const READABLE_STREAM_READER_CLOSED_PROMISE_ENTRY_SLOT: &str =
    "__moliReadableStreamReaderClosedPromiseEntry";
pub(super) const READABLE_STREAM_BYOB_REQUEST_CONTROLLER_SLOT: &str =
    "__moliReadableStreamByobRequestController";
pub(super) const READABLE_STREAM_BYOB_REQUEST_VIEW_SLOT: &str =
    "__moliReadableStreamByobRequestView";
pub(super) const READABLE_STREAM_ITERATOR_READER_SLOT: &str = "__moliReadableStreamIteratorReader";
pub(super) const READABLE_STREAM_ITERATOR_CLOSED_SLOT: &str = "__moliReadableStreamIteratorClosed";
pub(super) const READABLE_STREAM_ITERATOR_PREVENT_CANCEL_SLOT: &str =
    "__moliReadableStreamIteratorPreventCancel";
pub(super) const READABLE_STREAM_ITERATOR_RETURNING_SLOT: &str =
    "__moliReadableStreamIteratorReturning";
pub(super) const READABLE_STREAM_ITERATOR_OPERATION_ACTIVE_SLOT: &str =
    "__moliReadableStreamIteratorOperationActive";
pub(super) const READABLE_STREAM_ITERATOR_OPERATIONS_SLOT: &str =
    "__moliReadableStreamIteratorOperations";
pub(super) const READABLE_STREAM_ASYNC_ITERATOR_PROTOTYPE_SLOT: &str =
    "__moliReadableStreamAsyncIteratorPrototype";
pub(super) const WRITABLE_STREAM_LOCKED_SLOT: &str = "__moliWritableStreamLocked";
pub const WRITABLE_STREAM_SINK_SLOT: &str = "__moliWritableStreamSink";
pub(super) const WRITABLE_STREAM_CONTROLLER_SLOT: &str = "__moliWritableStreamController";
pub(super) const WRITABLE_STREAM_ALGORITHMS_SLOT: &str = "__moliWritableStreamAlgorithms";
pub(super) const WRITABLE_STREAM_WRITER_STREAM_SLOT: &str = "__moliWritableStreamWriterStream";
pub(super) const WRITABLE_STREAM_CURRENT_WRITER_SLOT: &str = "__moliWritableStreamCurrentWriter";
pub(super) const WRITABLE_STREAM_WRITER_READY_PROMISE_SLOT: &str =
    "__moliWritableStreamWriterReadyPromise";
pub(super) const WRITABLE_STREAM_WRITER_CLOSED_PROMISE_SLOT: &str =
    "__moliWritableStreamWriterClosedPromise";
pub(super) const WRITABLE_STREAM_CLOSED_SLOT: &str = "__moliWritableStreamClosed";
pub(super) const WRITABLE_STREAM_TARGET_READABLE_SLOT: &str = "__moliWritableStreamTargetReadable";
pub(super) const WRITABLE_STREAM_TRANSFORMER_SLOT: &str = "__moliWritableStreamTransformer";
pub(super) const WRITABLE_STREAM_MODE_SLOT: &str = "__moliWritableStreamMode";
pub(super) const WRITABLE_STREAM_STRATEGY_SLOT: &str = "__moliWritableStreamStrategy";
pub(super) const WRITABLE_STREAM_PIPE_OWNER_SLOT: &str = "__moliWritableStreamPipeOwner";
pub const TRANSFORM_STREAM_READABLE_SLOT: &str = "__moliTransformStreamReadable";
pub const TRANSFORM_STREAM_WRITABLE_SLOT: &str = "__moliTransformStreamWritable";
pub(super) const STREAM_CONTROLLER_STREAM_SLOT: &str = "__moliStreamControllerStream";
pub(super) const STREAM_CONTROLLER_SIGNAL_SLOT: &str = "__moliStreamControllerSignal";
pub(super) const STREAM_CONTROLLER_WRITABLE_STREAM_SLOT: &str =
    "__moliStreamControllerWritableStream";
pub const STREAM_CONTROLLER_ALGORITHMS_SLOT: &str = "__moliStreamControllerAlgorithms";
pub(super) const TRANSFORM_STREAM_CONTROLLER_FINISH_PROMISE_SLOT: &str =
    "__moliTransformStreamControllerFinishPromise";
pub(super) const TRANSFORM_STREAM_CONTROLLER_FINISH_RESIDENCE_SLOT: &str =
    "__moliTransformStreamControllerFinishResidence";
