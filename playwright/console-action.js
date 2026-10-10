// Drive the OWL ops console as one of the cast, headlessly.
//
//   node console-action.js <console-url> <username> <password> <action>
//
// action: whoami | evaluate | sign | fire | approve
//
// WHY THIS EXISTS
//
// Signing an order, requesting fires and approving them are NOT sandbox
// work. They are the scene's decisions, made by Bruno and Celia through
// the console -- which is the surface the GPUI app will replace. Celia
// and Diego cannot do them any other way: they hold no `openshell-user`
// role, have no workspace and no sandbox, and authenticate straight to
// Keycloak through the `owl-console` public client.
//
// So an unattended run of the scene has to drive the browser, not shell
// out to a sandbox. Doing it through the console also tests the path a
// person will actually take, and leaves a regression harness behind for
// whatever replaces it.
//
// The same Keycloak selectors as keycloak-login.js, for the same reason:
// they are stable across Keycloak 26+.

const { chromium } = require('playwright');

const ACTIONS = {
  whoami: null, // log in and report who the console thinks you are
  evaluate: 'button:has-text("Evaluate the courses of action")',
  sign: '#btnSign',
  fire: '#btnFire',
  approve: '#btnApprove',
};

const [url, username, password, action = 'whoami'] = process.argv.slice(2);

if (!url || !username || !password || !(action in ACTIONS)) {
  console.error(
    `usage: console-action.js <url> <user> <pass> <${Object.keys(ACTIONS).join('|')}>`
  );
  process.exit(2);
}

(async () => {
  const browser = await chromium.launch({ headless: true });
  // ignoreHTTPSErrors: the console's Route may be on the default ingress
  // certificate even when the gateway's is not.
  const context = await browser.newContext({ ignoreHTTPSErrors: true });
  const page = await context.newPage();

  try {
    await page.goto(url, { waitUntil: 'domcontentloaded', timeout: 30000 });

    // Sign in, unless a session is already live.
    //
    // Decided on STATE, not on the button being visible yet: the page is
    // a small SPA, so immediately after domcontentloaded the control may
    // not be rendered, isVisible() answers false, and the login is
    // silently skipped -- which looks exactly like a failed login.
    await page.waitForSelector('#whoami, #loginBtn', { timeout: 30000 });
    const signedIn = !/not signed in/i.test(
      (await page.textContent('#whoami').catch(() => '')) || 'not signed in'
    );
    if (!signedIn) {
      await page.waitForSelector('#loginBtn', { timeout: 30000 });
      await page.click('#loginBtn');
      await page.waitForSelector('#username', { timeout: 30000 });
      await page.fill('#username', username);
      await page.fill('#password', password);
      await page.click('#kc-login');
      await page.waitForURL((u) => !u.href.includes('/realms/'), { timeout: 30000 });
      // The redirect lands before the SPA has fetched /api/me, so
      // #whoami still reads "not signed in" for a moment. Waiting for
      // the element is not enough; wait for the STATE.
      await page
        .waitForFunction(
          () => !/not signed in/i.test(document.querySelector('#whoami')?.textContent || ''),
          { timeout: 30000 }
        )
        .catch(() => {});
    }

    await page.waitForSelector('#whoami', { timeout: 30000 });
    const who = (await page.textContent('#whoami')) || '';
    console.log(`whoami: ${who.replace(/\s+/g, ' ').trim()}`);

    const selector = ACTIONS[action];
    if (selector) {
      const button = page.locator(selector);
      // A disabled button is a RESULT, not a failure: the console greys
      // out what this identity's roles do not permit. Report it and exit
      // non-zero so a caller can tell the difference.
      if (await button.isDisabled().catch(() => true)) {
        console.log(`action ${action}: DISABLED for ${username}`);
        process.exit(3);
      }
      await button.click();
      // The console writes every tool reply into #out, refusals
      // included. Evaluating the courses of action fans out to six tool
      // calls and takes about twenty seconds, so wait for the text to
      // CHANGE rather than for a fixed interval -- six seconds looked
      // exactly like "nothing happened".
      const before = (await page.textContent('#out').catch(() => '')) || '';
      // Ignore the boot line. `boot()` finishes a few seconds after the
      // page settles and writes "Signed in. The map is live." into the
      // same box -- so waiting for #out to merely CHANGE returns on the
      // boot message and reports the action as having produced nothing.
      await page
        .waitForFunction(
          (prev) => {
            const now = (document.querySelector('#out')?.textContent) || '';
            return now !== prev && !/^\s*Signed in\. The map is live\.\s*$/.test(now);
          },
          before,
          { timeout: Number(process.env.OWL_CONSOLE_TIMEOUT_MS || 45000) }
        )
        .catch(() => {});
    }

    const out = (await page.textContent('#out').catch(() => '')) || '';
    console.log('--- console output ---');
    console.log(out.replace(/\n{3,}/g, '\n\n').trim().slice(0, 6000));

    // Evaluating the courses of action fills the TABLE, not #out, so the
    // numbers anyone wants to eyeball -- "COA 1 at 0.80" -- never showed
    // up in this output at all.
    const coas = (await page.textContent('#coas').catch(() => '')) || '';
    if (coas.trim() && !/not evaluated yet/i.test(coas)) {
      console.log('--- courses of action ---');
      console.log(coas.replace(/\s+/g, ' ').trim().slice(0, 1200));
    }
  } catch (err) {
    console.error(`console action failed for ${username}: ${err.message}`);
    const body = await page.textContent('body').catch(() => '');
    if (body) console.error(`page said: ${body.replace(/\s+/g, ' ').slice(0, 300)}`);
    process.exitCode = 1;
  } finally {
    await page.close().catch(() => {});
    await browser.close().catch(() => {});
  }
  process.exit(process.exitCode || 0);
})();
