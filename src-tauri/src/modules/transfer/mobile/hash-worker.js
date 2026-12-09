importScripts('/sha256.js');

const hash = hashwasm.createSHA256();
self.addEventListener('message', async ({ data }) => {
  try {
    const state = await hash;
    if (data.final) {
      self.postMessage({ digest: state.digest('hex') });
    } else {
      state.update(new Uint8Array(await data.blob.arrayBuffer()));
      self.postMessage({ added: true });
    }
  } catch (error) {
    self.postMessage({ error: String(error) });
  }
});
