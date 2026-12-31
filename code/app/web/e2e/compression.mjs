// Drives the compression project in a real browser. Needs Playwright and `npm run dev`:
//   node e2e/compression.mjs [url]
// Without a GPU, Chromium renders with SwiftShader.
import { chromium } from 'playwright';

const browser = await chromium.launch({
    channel: 'chromium',
    args: ['--enable-unsafe-webgpu', '--use-webgpu-adapter=swiftshader', '--enable-features=Vulkan',
        '--use-vulkan=swiftshader', '--use-angle=swiftshader']
});
const page = await browser.newPage({ viewport: { width: 1400, height: 900 } });
page.setDefaultTimeout(10000);
const errors = [];
page.on('pageerror', (e) => errors.push(e.message));
page.on('console', (m) => { if (m.type() === 'error' && m.text().trim()) errors.push(m.text()+' '+m.location().url); });

const check = (name, ok, detail = '') => {
    console.log(`${ok ? '✓' : '✗'} ${name} ${detail}`);
    if (!ok) process.exitCode = 1;
};
const text = async (selector) => (await page.textContent(selector)).replace(/\s+/g, ' ').trim();
const status = async (pattern) => {
    await page.waitForFunction(([p]) => new RegExp(`${p}|❌`).test(document.querySelector('#status-message').textContent), [pattern], { timeout: 90000 });
    const found = await text('#status-message');
    check(pattern, !found.includes('❌'), found);
};
/** Clicks and waits for the player to change. */
const move = async (selector) => {
    const before = await text('#player-info');
    await page.click(selector);
    await page.waitForFunction((t) => document.querySelector('#player-info').textContent.replace(/\s+/g, ' ').trim() !== t, before);
    return text('#player-info');
};
const vertices = (info) => Number(info.match(/([\d,]+) of [\d,]+ vertices/)[1].replaceAll(',', ''));
const level = (info) => Number(info.match(/Level (\d+)/)[1]);

try {
    await page.goto(process.argv[2] ?? 'http://localhost:5173/');
    await page.waitForFunction(() => document.querySelector('#status-message')?.textContent.includes('Ready'));
    await page.selectOption('select', 'compression');
    await page.selectOption('#example-select', 'wall-e');
    await status('Loaded');
    await page.click('[data-stage-id="compress"]');
    await page.click('#execute-stage-btn');
    await status('smaller');

    const full = await text('#player-info');
    check('the whole file is decoded', /Level (\d+)\/\1 /.test(full), full);
    const base = await move('#player-start');
    check('base mesh', level(base) === 0 && vertices(base) < 200, base);

    // Reach a level with enough vertices, then step inside the next one.
    for (let i = 0; i < 30; i++) await move('#player-next');
    let info = await text('#player-info');
    check('30 levels forward', level(info) === 30, info);
    for (const step of ['1', '10']) {
        await page.selectOption('#player-step', step);
        const from = vertices(info);
        const next = await move('#player-next');
        const gained = vertices(next) - from;
        check(`step of ${step}`, gained > 0 && gained <= Number(step), next);
        const back = await move('#player-prev');
        check(`step of ${step} back`, vertices(back) === from, back);
        info = back;
    }

    await page.click('#player-play');
    await page.waitForFunction(() => /Level (\d+)\/\1 /.test(document.querySelector('#player-info').textContent));
    check('streams to the end', true, await text('#player-info'));

    await page.reload();
    await page.waitForFunction(() => document.querySelector('#status-message')?.textContent.includes('Ready'));
    await page.selectOption('select', 'compression');
    await page.click('.stored-open');
    await status('Streaming');

    // Every example, from loading to the complete model. A compressed one only streams.
    await page.$eval('#player-rate', (e) => { e.value = 'Infinity'; });
    for (const id of await page.$$eval('#example-select option', (o) => o.map((x) => x.value).filter(Boolean))) {
        if (id === 'dragon-full') continue;
        await page.selectOption('#example-select', id);
        await status('Press Run All');
        await page.click('#execute-all-btn');
        await status('Received in');
    }

    await page.click('#mode-batch');
    await page.click('#batch-test-btn');
    await status('Batch test: \\d+/\\d+');
    check('batch test', /\b0 failed/.test(await text('#batch-results')), (await text('#batch-results')).slice(0, 60));
    check('no error in the console', errors.length === 0, errors.join('\n'));
} finally {
    await browser.close();
}
