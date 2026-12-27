function largeArrayBufferProbe() {
  const length = 2 ** 31 + 17;
  const buffer = new ArrayBuffer(length);
  const bytes = new Uint8Array(buffer);
  const offsets = [0, 4095, 2 ** 30, length - 1];
  const zeroed = offsets.every(offset => bytes[offset] === 0);
  bytes[0] = 63;
  const view = new DataView(buffer);
  view.setUint32(length - 4, 0x12345678);
  function copyResult(construct) {
    try {
      return construct().size;
    } catch (error) {
      return error.name;
    }
  }
  const blobCopies = [
    copyResult(() => new Blob([buffer])),
    copyResult(() => new Blob(['x', new Uint8Array(buffer, 18)])),
    copyResult(() => new File([view], 'large.bin')),
    copyResult(() => new Blob([new DataView(buffer, length - 4, 4)])),
  ];
  let transferred;
  const detached = new Blob([buffer], {
    get type() {
      transferred = buffer.transfer();
      return '';
    },
  });
  return {
    blobCopies,
    detachedSize: detached.size,
    length: transferred.byteLength,
    zeroed,
    first: new Uint8Array(transferred)[0],
    lastWord: new DataView(transferred).getUint32(length - 4),
    sourceDetached: buffer.byteLength === 0,
  };
}
