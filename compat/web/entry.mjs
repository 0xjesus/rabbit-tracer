// Página de prueba en navegador real (PLAN 6.3): @sentry/browser 11 contra rabbit-tracer por devhost.
import * as Sentry from 'sentry-browser-11';

const dsn = new URLSearchParams(location.search).get('dsn');
Sentry.init({
  dsn,
  release: 'compat-nav@1.0.0',
  environment: 'nav',
  tracesSampleRate: 1.0,
});
const status = (t) => {
  document.getElementById('status').textContent = t;
};
const tagged = (name, fn) =>
  Sentry.withScope((s) => {
    s.setTag('scenario', name);
    fn(s);
  });
document.getElementById('exc').onclick = async () => {
  tagged('nav-exception', () => Sentry.captureException(new TypeError('nav real browser type error')));
  status((await Sentry.flush(5000)) ? 'excepcion enviada' : 'excepcion: flush falló');
};
document.getElementById('msg').onclick = async () => {
  tagged('nav-message', () => Sentry.captureMessage('nav real browser message', 'warning'));
  status((await Sentry.flush(5000)) ? 'mensaje enviado' : 'mensaje: flush falló');
};
document.getElementById('uncaught').onclick = () => {
  setTimeout(() => {
    throw new Error('nav real browser uncaught');
  }, 0);
  setTimeout(async () => status((await Sentry.flush(5000)) ? 'no capturada enviada' : 'no capturada: flush falló'), 300);
};
document.getElementById('feedback').onclick = async () => {
  Sentry.captureFeedback({ message: 'feedback desde navegador real', name: 'Persona', email: 'persona@example.com' });
  status((await Sentry.flush(5000)) ? 'feedback enviado' : 'feedback: flush falló');
};
status('listo');
