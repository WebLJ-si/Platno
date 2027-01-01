const form = document.querySelector('form');
const address = document.querySelector('#address');
const statusText = document.querySelector('#status');

async function connect(input) {
  form.hidden = true;
  statusText.textContent = 'Connecting…';
  try {
    if (await window.__TAURI_INTERNALS__.invoke('connect', { input })) return;
    statusText.textContent = '';
  } catch (error) {
    statusText.textContent = String(error);
  }
  form.hidden = false;
  address.focus();
}

form.addEventListener('submit', event => {
  event.preventDefault();
  connect(address.value);
});
if (location.hash === '#change') {
  form.hidden = false;
  statusText.textContent = '';
  address.focus();
} else {
  connect(null);
}
