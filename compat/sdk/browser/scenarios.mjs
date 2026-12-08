// Escenarios de @sentry/browser y @sentry/vue con DOM simulado (happy-dom).
// Uso: SENTRY_DSN=... node scenarios.mjs <paquete> [ratelimit]
//   paquete: sentry-browser-11 | sentry-browser-7 | sentry-vue-11 | sentry-vue-7
// La prueba en navegador real se hace aparte con `nav` (PLAN 6.3). Datos inventados.
import { GlobalRegistrator } from '@happy-dom/global-registrator';
import { createRequire } from 'node:module';

GlobalRegistrator.register({ url: 'http://compat.localhost/app/page?x=1', settings: { fetch: { disableSameOriginPolicy: true } } });

const require = createRequire(import.meta.url);
const pkg = process.argv[2];
const isVue = pkg.startsWith('sentry-vue');
// Los paquetes CJS (v7) exponen el API completo solo en `default` al importarlos desde ESM.
const mod = await import(pkg);
const Sentry = typeof mod.withScope === 'function' ? mod : mod.default;
const major = Number(require(`${pkg}/package.json`).version.split('.')[0]);
const dsn = process.env.SENTRY_DSN;
// @sentry/vue 7 no reexporta el transporte: se toma del @sentry/browser del que depende esa misma versión.
const makeFetchTransport =
  Sentry.makeFetchTransport ??
  (await import(require.resolve('@sentry/browser', { paths: [require.resolve(`${pkg}/package.json`)] }))).makeFetchTransport;

let app;
if (isVue) {
  const { createApp, h } = await import('vue');
  app = createApp({
    render() {
      return h('div', [h({ name: 'Boom', setup() { throw new Error('compat vue component error'); } })]);
    },
  });
}

Sentry.init({
  dsn,
  ...(isVue ? { app } : {}),
  // El SDK busca un fetch "limpio" en un iframe que happy-dom cierra al momento. Se usa su propio transporte
  // con el fetch de la ventana; el armado y el envío siguen siendo los del SDK.
  transport: (options) => makeFetchTransport(options, window.fetch.bind(window)),
  release: 'compat-web@2.0.0',
  environment: 'compat',
  tracesSampleRate: 1.0,
  sendClientReports: true,
  beforeSend(event) {
    return event.tags && event.tags.drop === 'yes' ? null : event;
  },
});

const tagged = (name, fn) =>
  Sentry.withScope((scope) => {
    scope.setTag('scenario', name);
    fn(scope);
  });

if (process.argv[3] === 'ratelimit') {
  // Con el proyecto limitado (429 + Retry-After), el SDK debe mandar solo el primer envío y callar el resto.
  tagged('ratelimit-1', () => Sentry.captureException(new Error('compat browser rate limited 1')));
  await Sentry.flush(5000);
  await new Promise((r) => setTimeout(r, 1000));
  for (let i = 2; i <= 4; i++) tagged(`ratelimit-${i}`, () => Sentry.captureException(new Error(`compat browser rate limited ${i}`)));
  await Sentry.flush(5000);
  await Sentry.close(5000);
  await GlobalRegistrator.unregister();
  process.exit(0);
}

tagged('capture-exception', () => Sentry.captureException(new TypeError("Cannot read properties of undefined (reading 'x')")));
tagged('message-warning', () => Sentry.captureMessage('compat browser message', 'warning'));
tagged('message-info', () => Sentry.captureMessage('compat browser info', 'info'));
tagged('context', (scope) => {
  scope.setUser({ id: 'web-1', email: 'persona@example.com' });
  scope.setTag('page', 'checkout');
  scope.setExtra('cart', { items: 3 });
  Sentry.addBreadcrumb({ category: 'ui.click', message: 'button#pay' });
  Sentry.captureException(new Error('compat browser error with context'));
});
tagged('fingerprint', (scope) => {
  scope.setFingerprint(['{{ default }}', 'web']);
  Sentry.captureException(new Error('compat browser fingerprint'));
});
tagged('chunk-load', () => {
  const e = new Error('Loading chunk 123 failed.\n(error: http://compat.localhost/assets/123.abc123.js)');
  e.name = 'ChunkLoadError';
  Sentry.captureException(e);
});
tagged('dropped-by-before-send', (scope) => {
  scope.setTag('drop', 'yes');
  Sentry.captureException(new Error('dropped'));
});
// Excepción no capturada: el evento de error de la ventana, que es lo que escucha el SDK.
window.dispatchEvent(
  new window.ErrorEvent('error', { error: new Error('compat uncaught window error'), message: 'compat uncaught window error', filename: 'http://compat.localhost/app.js', lineno: 10, colno: 5 }),
);
if (typeof Sentry.startSpan === 'function') {
  Sentry.startSpan({ name: '/checkout', op: 'pageload' }, () => {
    Sentry.startSpan({ name: 'GET /api/cart', op: 'http.client' }, () => {});
  });
}
if (Sentry.logger && typeof Sentry.logger.info === 'function') Sentry.logger.info('compat browser log');
if (typeof Sentry.captureFeedback === 'function') {
  Sentry.captureFeedback({ message: 'no pude pagar', name: 'Persona', email: 'persona@example.com', url: window.location.href });
}
if (isVue) {
  const root = document.createElement('div');
  document.body.appendChild(root);
  try {
    app.mount(root);
  } catch {
    // El error del componente ya lo reporta la integración de Vue.
  }
}

await Sentry.flush(5000);
// Da tiempo a que salgan sesiones y client reports.
await new Promise((r) => setTimeout(r, 500));
await Sentry.close(5000);
await GlobalRegistrator.unregister();
process.exit(0);
