// Drives the compression project in a real browser. Needs Playwright and `npm run dev`:
//   node e2e/compression.mjs [url]
// Without a GPU, Chromium renders with SwiftShader.
import { chromium } from 'playwright';
import { createServer } from 'node:http';
import { readFile } from 'node:fs/promises';

// A slow storage on another site: 100 KB every 50 ms, and a file cut in the middle.
const dragon = await readFile(new URL('../../../../test-assets/examples/dragon-437k.plyc', import.meta.url));
const cuts = {};
const storage = createServer(async (request, response) => {
    // Connections that break every 300 KB, on servers that can resume and on others.
    const broken = request.url.match(/broken|unranged/)?.[0];
    if (broken) {
        const from = broken === 'broken' ? Number(request.headers.range?.match(/bytes=(\d+)-/)?.[1] ?? 0) : 0;
        cuts[broken] = (cuts[broken] ?? 0) + 1;
        const end = Math.min(dragon.length, broken === 'broken' ? from + 300000 : 300000 * cuts[broken]);
        response.writeHead(from ? 206 : 200, { 'Access-Control-Allow-Origin': '*', 'Content-Length': dragon.length - from });
        response.write(dragon.subarray(from, end), () => (end < dragon.length ? setTimeout(() => response.destroy(), 100) : response.end()));
        return;
    }
    const known = /slow|cut|untold/.test(request.url);
    const headers = { 'Access-Control-Allow-Origin': '*' };
    const data = request.url.includes('cut') ? dragon.subarray(0, 300000) : dragon;
    if (known && !request.url.includes('untold')) headers['Content-Length'] = data.length;
    response.writeHead(known ? 200 : 404, headers);
    for (let i = 0; known && i < data.length; i += 100000) {
        response.write(data.subarray(i, i + 100000));
        await new Promise((resolve) => setTimeout(resolve, 50));
    }
    response.end();
});
await new Promise((resolve) => storage.listen(0, resolve));
const remote = `http://localhost:${storage.address().port}`;

const browser = await chromium.launch({
    channel: 'chromium',
    args: ['--enable-unsafe-webgpu', '--use-webgpu-adapter=swiftshader', '--enable-features=Vulkan',
        '--use-vulkan=swiftshader', '--use-angle=swiftshader']
});
const page = await browser.newPage({ viewport: { width: 1400, height: 900 } });
page.setDefaultTimeout(20000);
// Makes one compression run out of memory, on request.
await page.addInitScript(() => {
    const post = Worker.prototype.postMessage;
    Worker.prototype.postMessage = function (message, ...rest) {
        if (!window.failNext || message?.call !== 'compress') return post.call(this, message, ...rest);
        window.failNext = false;
        this.onmessage({ data: { id: message.id, crashed: true, error: 'unreachable' } });
    };
});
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
const level = (info) => Number(info.match(/Level of detail (\d+)/)[1]);

try {
    await page.goto(process.argv[2] ?? 'http://localhost:5173/');
    await page.waitForFunction(() => document.querySelector('#status-message')?.textContent.includes('Ready'));
    await page.selectOption('select', 'compression');
    await page.selectOption('#example-select', 'wall-e');
    await status('Loaded');
    check('the next stage is proposed', (await text('#execute-stage-label')) === 'Run: Pre-process');
    await page.click('#execute-stage-btn');
    await status('121 parts|119 parts|parts:');
    await page.click('#execute-stage-btn');
    await status('smaller');
    check('then streaming', (await text('#execute-stage-label')) === 'Run: Stream');
    const stats = await text('.compression-stats');
    check('times are shown', /Compression ?[\d.]+ m?s/.test(stats) && /Decompression ?[\d.]+ m?s/.test(stats), stats.match(/Time.*Displayed/)?.[0]);

    const full = await text('#player-info');
    check('the whole file is decoded', /Level of detail (\d+)\/\1 /.test(full), full);
    const base = await move('#player-start');
    check('base mesh', level(base) === 0 && vertices(base) < 200, base);

    // Reach a level with enough vertices, then step inside the next one.
    for (let i = 0; i < 6; i++) await move('#player-next');
    let info = await text('#player-info');
    check('6 levels forward', level(info) === 6 && !info.includes('+'), info);
    await page.selectOption('#player-step', 'wave');
    await move('#player-next');
    check('one wave and back', vertices(await move('#player-prev')) === vertices(info));
    for (const step of ['1', '10', '100']) {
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
    await page.waitForFunction(() => /Level of detail (\d+)\/\1 /.test(document.querySelector('#player-info').textContent));
    check('streams to the end', true, await text('#player-info'));

    await page.reload();
    await page.waitForFunction(() => document.querySelector('#status-message')?.textContent.includes('Ready'));
    await page.selectOption('select', 'compression');
    await page.click('.stored-open');
    await status('Streaming');

    // Other models can be chosen at any time, even while a large one is being compressed.
    await page.selectOption('#example-select', 'dragon-large');
    await status('Press Run All');
    await page.click('#execute-all-btn');
    await status('Simplifying');
    await page.selectOption('#example-select', 'dragon');
    await status('Loaded Dragon, 23k');
    check('the choice stays visible', await page.$eval('#example-select', (e) => e.value) === 'dragon');

    // The right panel comes back with any stage.
    await page.click('.details-panel .panel-collapse-btn');
    await page.click('[data-stage-id="load"]');
    check('the properties panel opens again', await page.isVisible('.stream-url input') && !(await page.$('.details-panel.collapsed')));

    // The wheel scrolls the panel under the mouse, and moves the camera only over the scene.
    const panel = page.locator('.details-panel .panel-content').first();
    await page.click('[data-stage-id="compress"]');
    await panel.hover();
    await page.mouse.wheel(0, 400);
    await page.waitForFunction(() => document.querySelector('.details-panel .panel-content').scrollTop > 100);
    check('the properties panel scrolls', true);
    const scene = page.locator('canvas').first();
    const before = await scene.screenshot();
    await scene.hover();
    await page.mouse.wheel(0, 400);
    await page.waitForTimeout(1000);
    check('the wheel zooms over the scene', !before.equals(await scene.screenshot()));

    // From another site, as it arrives.
    const open = async (url) => {
        await page.click('[data-stage-id="load"]');
        await page.fill('#stream-url', url);
        await page.click('.stream-url button');
    };
    await open(`${remote}/slow.plyc`);
    await page.waitForFunction(() => /Level of detail [1-9]/.test(document.querySelector('#player-info').textContent));
    const early = await text('#player-info');
    check('visible before the end', level(early) < 20, early);
    check('compression is marked as done', await page.$eval('[data-stage-id="compress"]', (e) => e.classList.contains('skipped')));
    await page.click('#player-end');
    await page.waitForFunction(() => /Level of detail (\d+)\/\1 /.test(document.querySelector('#player-info').textContent), null, { timeout: 60000 });
    check('jumps to the end once it has arrived', true, await text('#player-info'));
    await open(`${remote}/untold.plyc`);
    await status('Received and displayed');
    for (const file of ['broken', 'unranged']) {
        await open(`${remote}/${file}.plyc`);
        await status('Received and displayed');
        check(`${file}: resumed after a cut`, cuts[file] >= 3 && /860 KB of 860 KB|859 KB of 859 KB/.test(await text('#player-info')), `${cuts[file]} connections`);
    }
    for (const [file, message] of [['cut', 'incomplete'], ['missing', '404']]) {
        await open(`${remote}/${file}.plyc`);
        await page.waitForFunction((m) => document.querySelector('#status-message').textContent.includes(m), message);
        check(`${file} file: ${message}`, true);
    }
    errors.splice(0, errors.length, ...errors.filter((e) => !/404|ERR_/.test(e)));

    // Every example, from loading to the complete model. A compressed one only streams.
    await page.$eval('#player-rate', (e) => { e.value = 'Infinity'; });
    for (const id of await page.$$eval('#example-select option', (o) => o.map((x) => x.value).filter(Boolean))) {
        if (id === 'dragon-large' || id === 'planet') continue;
        await page.selectOption('#example-select', id);
        if (id !== 'dragon-stream') {
            await status('Press Run All');
            await page.click('#execute-all-btn');
        }
        await status('Received and displayed');
    }

    // Out of memory: a clear message, and the application still works.
    await page.selectOption('#example-select', 'jellyfish');
    await status('Press Run All');
    await page.evaluate(() => { window.failNext = true; });
    await page.click('#execute-all-btn');
    await page.waitForFunction(() => document.querySelector('#status-message').textContent.includes('Not enough memory'));
    errors.splice(0, errors.length, ...errors.filter((e) => !e.includes('Not enough memory')));
    await page.selectOption('#example-select', 'foam');
    await status('Press Run All');
    await page.click('#execute-all-btn');
    await status('Received and displayed');

    // Without the merge, the exported OBJ has as many vertices and faces as the original file.
    await page.selectOption('#example-select', 'wall-e');
    await status('Press Run All');
    await page.click('[data-stage-id="compress"]');
    await page.uncheck('[data-param="mergeVertices"]');
    await page.selectOption('#param-multiplex', 'Proportional');
    await page.click('#execute-all-btn');
    await status('Received and displayed');
    await page.click('[data-stage-id="export"]');
    await page.selectOption('#param-exportFormat', 'obj');
    const [file] = await Promise.all([page.waitForEvent('download'), page.click('#execute-stage-btn')]);
    const obj = await readFile(await file.path(), 'utf8');
    const lines = (kind) => obj.match(new RegExp(`^${kind} `, 'gm')).length;
    check('the exported OBJ is complete', lines('v') === 21360 && lines('f') === 18080, `${lines('v')} vertices, ${lines('f')} faces`);

    await page.click('#mode-batch');
    await page.click('#batch-test-btn');
    await status('Batch test: \\d+/\\d+');
    check('batch test', /\b0 failed/.test(await text('#batch-results')), (await text('#batch-results')).slice(0, 60));
    check('no error in the console', errors.length === 0, errors.join('\n'));
} finally {
    await browser.close();
    storage.close();
    storage.closeAllConnections();
}
