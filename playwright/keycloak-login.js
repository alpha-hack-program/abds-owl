// Submit the Keycloak login form for an OAuth flow the openshell CLI
// started, so the guide can be run without a human at a browser.
//
//   node keycloak-login.js <authorization-url> <username> <password>
//
// The CLI opens a browser and blocks on a callback to a random
// 127.0.0.1 port. scripts/headless-login.sh captures the URL it would
// have opened and hands it here; this fills the form and lets the
// redirect complete, which is what unblocks the CLI.
//
// Adapted from alpha-hack-program/openshell-demos
// docs/headless-browser-automation.md, whose notes on this are from a
// live cluster.

const { chromium } = require('playwright');

const [url, username, password] = process.argv.slice(2);

if (!url || !username || !password) {
  console.error('usage: keycloak-login.js <url> <username> <password>');
  process.exit(2);
}

(async () => {
  const browser = await chromium.launch({ headless: true });
  // ignoreHTTPSErrors because a lab Keycloak usually rides the default
  // ingress certificate, which is self-signed by ingress-operator. OWL's
  // own gateway Route has a real Let's Encrypt certificate, but Keycloak
  // is a separate Route and often does not.
  const context = await browser.newContext({ ignoreHTTPSErrors: true });
  const page = await context.newPage();

  try {
    await page.goto(url, { waitUntil: 'domcontentloaded', timeout: 30000 });

    // Stable across Keycloak 26+.
    await page.fill('#username', username);
    await page.fill('#password', password);
    await page.click('#kc-login');

    // The CLI's callback listener is on a random loopback port, so match
    // the host rather than the whole URL.
    await page.waitForURL(/localhost|127\.0\.0\.1/, { timeout: 30000 });
    console.log(`logged in as ${username}`);
  } catch (err) {
    // Print what the page actually says. A wrong password renders an
    // error on the form rather than failing navigation, and without this
    // the only symptom is a timeout that names nothing.
    const body = await page.textContent('body').catch(() => '');
    const alert = (body || '').replace(/\s+/g, ' ').slice(0, 300);
    console.error(`login failed for ${username}: ${err.message}`);
    if (alert) console.error(`page said: ${alert}`);
    process.exitCode = 1;
  } finally {
    await page.close().catch(() => {});
    await browser.close().catch(() => {});
  }

  // Do not wait for the event loop to drain; Playwright can keep it alive.
  process.exit(process.exitCode || 0);
})();
