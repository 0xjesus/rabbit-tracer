// Escenarios de @sentry/node para el corpus y las pruebas de compatibilidad (PLAN 6.3).
// Uso: SENTRY_DSN=... node scenarios.cjs <paquete> <modo>
//   paquete: sentry-node-11 | sentry-node-8 | sentry-node-7
//   modo: main (casi todo), uncaught (excepción no capturada), tunnel (modo túnel), ratelimit (respuesta 429)
// RT_TUNNEL_URL: URL del túnel (por defecto `${RT_REC_BASE}/tunnel`, la del grabador).
// Cada evento lleva el tag `scenario`. Datos inventados.
'use strict';
const [pkg, mode = 'main'] = process.argv.slice(2);
const Sentry = require(pkg);
const major = Number(require(`${pkg}/package.json`).version.split('.')[0]);
const dsn = process.env.SENTRY_DSN;
const base = process.env.RT_REC_BASE;

const init = (extra = {}) =>
  Sentry.init({
    dsn,
    release: 'compat@1.2.3',
    serverName: 'compat-host',
    environment: 'compat',
    tracesSampleRate: 1.0,
    sendClientReports: true,
    beforeSend(event) {
      return event.tags && event.tags.drop === 'yes' ? null : event;
    },
    ...(major >= 9 && major < 11 ? { enableLogs: true } : {}),
    ...extra,
  });

const tagged = (name, fn) =>
  Sentry.withScope((scope) => {
    scope.setTag('scenario', name);
    fn(scope);
  });

async function main() {
  init();
  tagged('capture-exception', () => Sentry.captureException(new TypeError('compat type error')));
  for (const level of ['debug', 'info', 'warning', 'error', 'fatal']) {
    tagged(`message-${level}`, () => Sentry.captureMessage(`compat message ${level}`, level));
  }
  tagged('context', (scope) => {
    scope.setUser({ id: 'u-1', email: 'persona@example.com', username: 'persona' });
    scope.setTag('component', 'billing');
    scope.setExtra('orderId', 1234);
    scope.setContext('device', { name: 'compat-box' });
    Sentry.addBreadcrumb({ category: 'auth', message: 'user logged in', level: 'info' });
    Sentry.addBreadcrumb({ category: 'http', data: { url: '/api/x', method: 'GET', status_code: 500 }, type: 'http' });
    Sentry.captureException(new Error('compat error with context'));
  });
  tagged('fingerprint', (scope) => {
    scope.setFingerprint(['{{ default }}', 'custom-part']);
    Sentry.captureException(new Error('compat fingerprint'));
  });
  tagged('fingerprint-only-custom', (scope) => {
    scope.setFingerprint(['payment', 'gateway-timeout']);
    Sentry.captureException(new Error('compat custom fingerprint'));
  });
  tagged('unicode', () => Sentry.captureException(new Error('Falló «firma» ✍️ — ñandú 日本')));
  tagged('dropped-by-before-send', (scope) => {
    scope.setTag('drop', 'yes');
    Sentry.captureException(new Error('dropped'));
  });
  tagged('big-payload-gzip', (scope) => {
    scope.setExtra('blob', 'x'.repeat(10) + 'abcdefghij0123456789'.repeat(3000));
    Sentry.captureException(new Error('compat big payload'));
  });
  tagged('attachment', (scope) => {
    scope.addAttachment({ filename: 'nota.txt', data: 'contenido de prueba', contentType: 'text/plain' });
    Sentry.captureException(new Error('compat with attachment'));
  });
  tagged('nested-cause', () => {
    const inner = new RangeError('inner cause');
    const outer = new Error('outer error', { cause: inner });
    Sentry.captureException(outer);
  });

  // Transacción o spans.
  if (typeof Sentry.startSpan === 'function') {
    Sentry.startSpan({ name: 'GET /compat', op: 'http.server' }, () => {
      Sentry.startSpan({ name: 'SELECT * FROM t WHERE id = ?', op: 'db.query' }, () => {});
      Sentry.startSpan({ name: 'SELECT * FROM t WHERE id = ?', op: 'db.query' }, () => {});
    });
  } else if (typeof Sentry.startTransaction === 'function') {
    const tx = Sentry.startTransaction({ name: 'GET /compat', op: 'http.server' });
    const child = tx.startChild({ op: 'db.query', description: 'SELECT 1' });
    child.finish();
    tx.finish();
  }

  // Logs (API nueva).
  if (Sentry.logger && typeof Sentry.logger.info === 'function') {
    Sentry.logger.info('compat log info', { orderId: 7 });
    Sentry.logger.error('compat log error');
  }

  // Check-in de cron.
  if (typeof Sentry.captureCheckIn === 'function') {
    const id = Sentry.captureCheckIn(
      { monitorSlug: 'compat-job', status: 'in_progress' },
      { schedule: { type: 'crontab', value: '*/5 * * * *' }, checkinMargin: 2, maxRuntime: 10, timezone: 'America/Mexico_City' },
    );
    Sentry.captureCheckIn({ checkInId: id, monitorSlug: 'compat-job', status: 'ok', duration: 1.5 });
  }

  // Feedback.
  if (typeof Sentry.captureFeedback === 'function') {
    Sentry.captureFeedback({ message: 'la app falló al firmar', name: 'Persona', email: 'persona@example.com' });
  } else if (typeof Sentry.captureUserFeedback === 'function') {
    const eventId = Sentry.captureMessage('compat feedback anchor');
    Sentry.captureUserFeedback({ event_id: eventId, name: 'Persona', email: 'persona@example.com', comments: 'la app falló' });
  }

  await Sentry.flush(5000);
  await Sentry.close(5000);
}

async function uncaught() {
  init();
  setTimeout(() => {
    throw new Error('compat uncaught exception');
  }, 10);
}

async function tunnel() {
  init({ tunnel: process.env.RT_TUNNEL_URL || `${base}/tunnel` });
  Sentry.withScope((s) => {
    s.setTag('scenario', 'tunnel');
    Sentry.captureException(new Error('compat via tunnel'));
  });
  await Sentry.flush(5000);
}

// Con el proyecto limitado (429 + Retry-After), el SDK debe mandar solo el primer envío y callar el resto.
async function ratelimit() {
  init();
  Sentry.withScope((s) => {
    s.setTag('scenario', 'ratelimit-1');
    Sentry.captureException(new Error('compat rate limited 1'));
  });
  await Sentry.flush(5000);
  await new Promise((r) => setTimeout(r, 1000));
  for (let i = 2; i <= 4; i++) {
    Sentry.withScope((s) => {
      s.setTag('scenario', `ratelimit-${i}`);
      Sentry.captureException(new Error(`compat rate limited ${i}`));
    });
  }
  await Sentry.flush(5000);
  await Sentry.close(5000);
}

({ main, uncaught, tunnel, ratelimit })[mode]().catch((e) => {
  console.error(e);
  process.exit(1);
});
