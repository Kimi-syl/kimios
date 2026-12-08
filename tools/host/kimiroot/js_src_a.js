// External script fixture: the page loads this before its inline script, so
// the inline one can only read the global if the order was honoured.
window.ANSWER = 42;
document.getElementById('t').textContent = 'a.js ran';