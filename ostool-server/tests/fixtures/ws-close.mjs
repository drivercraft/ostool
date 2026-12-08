// Exercise the same browser WebSocket close API used by the SE3588 validation.
const socket = new WebSocket(process.argv[2]);
let requested = false;
const deadline = setTimeout(() => {
  console.error('WebSocket close handshake timed out');
  process.exit(1);
}, 5000);

socket.addEventListener('message', ({ data }) => {
  if (typeof data !== 'string') return;
  if (JSON.parse(data).type === 'opened' && !requested) {
    requested = true;
    socket.close(1000, 'validation close');
  }
});
socket.addEventListener('error', (event) => {
  console.error(event.message ?? 'WebSocket error');
});
socket.addEventListener('close', ({ code, reason, wasClean }) => {
  clearTimeout(deadline);
  console.log(JSON.stringify({ code, reason, wasClean }));
  process.exit(code === 1000 && reason === 'validation close' && wasClean ? 0 : 1);
});
