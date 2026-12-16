// Тест URL-состояния вьюера: node bench/viewer/test-url-state.mjs
// Извлекает блок между маркерами url-state из template.html и гоняет round-trip на стабах.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const src = fs.readFileSync(path.join(here, 'template.html'), 'utf8');
const m = src.match(/\/\/ --- url-state ---\n([\s\S]*?)\/\/ --- \/url-state ---/);
assert.ok(m, 'блок url-state не найден в template.html');

const aliases = ['a', 'b', 'c'];
const RUNS = [{ id: 'r1', models: [{ alias: 'a' }] }, { id: 'r2', models: [{ alias: 'a' }, { alias: 'b' }] }];
const runById = Object.fromEntries(RUNS.map(r => [r.id, r]));
const TASKS = [{ id: 'T01', tags: ['read'] }, { id: 'T17', tags: ['project', 'frontend'] }];
const harnessIds = ['mark2', 'qwc', 'omp'];
const CMP_COLS = [['alias', 'модель', 0], ['passRate', 'pass %', 1], ['medWall', 'медиана', 1]];
const state = { mode: 'all', runId: null, selected: new Set(aliases), tag: null, harnesses: new Set(harnessIds), metric: 'pass', search: '', sort: { key: 'passRate', dir: -1 } };
const location = { hash: '', pathname: '/mark2/', search: '' };
let replaceCalls = 0;
const history = { replaceState: (n, t, url) => { replaceCalls++; const i = url.indexOf('#'); location.hash = i >= 0 ? url.slice(i) : ''; } };

const factory = new Function('state', 'aliases', 'runById', 'RUNS', 'TASKS', 'CMP_COLS', 'location', 'history', 'harnessIds',
  m[1] + '\nreturn {stateToHash, applyHash, syncUrl};');
const api = factory(state, aliases, runById, RUNS, TASKS, CMP_COLS, location, history, harnessIds);

const reset = () => Object.assign(state, { mode: 'all', runId: null, selected: new Set(aliases), tag: null, harnesses: new Set(harnessIds), metric: 'pass', search: '', sort: { key: 'passRate', dir: -1 } });
const sel = () => [...state.selected].sort();

// дефолт не порождает hash
reset();
assert.equal(api.stateToHash(), '');

// полный набор фильтров сериализуется и восстанавливается
Object.assign(state, { mode: 'run', runId: 'r2', selected: new Set(['b']), tag: 'project', harnesses: new Set(['mark2', 'qwc']), metric: 'time', search: 'qwen', sort: { key: 'medWall', dir: 1 } });
const h = api.stateToHash();
for (const part of ['mode=run', 'run=r2', 'sel=b', 'tag=project', 'h=mark2,qwc', 'metric=time', 'q=qwen', 'sort=medWall.1'])
  assert.ok(h.split('&').includes(part), `нет ${part} в ${h}`);
location.hash = '#' + h;
reset(); state.selected = new Set();
api.applyHash();
assert.equal(state.mode, 'run');
assert.equal(state.runId, 'r2');
assert.deepEqual(sel(), ['b']);
assert.equal(state.tag, 'project');
assert.deepEqual([...state.harnesses].sort(), ['mark2', 'qwc']);
assert.equal(state.metric, 'time');
assert.equal(state.search, 'qwen');
assert.deepEqual(state.sort, { key: 'medWall', dir: 1 });

// спецсимволы в поиске переживают round-trip
state.search = 'a&b c=d';
location.hash = '#' + api.stateToHash();
state.search = '';
api.applyHash();
assert.equal(state.search, 'a&b c=d');

// пустая выборка: sel= отличается от отсутствия sel
state.selected = new Set();
assert.ok(api.stateToHash().split('&').includes('sel='));
location.hash = '#sel=';
api.applyHash();
assert.deepEqual(sel(), []);
location.hash = '';
api.applyHash();
assert.deepEqual(sel(), ['a', 'b', 'c']);

// mode=run без sel выбирает модели прогона
location.hash = '#mode=run&run=r1';
api.applyHash();
assert.deepEqual(sel(), ['a']);

// неизвестные значения откатываются к дефолтам
location.hash = '#mode=bogus&run=nope&sel=a,zzz&tag=nope&h=nope&metric=bogus&sort=bogus.9';
api.applyHash();
assert.equal(state.mode, 'all');
assert.equal(state.runId, null);
assert.deepEqual(sel(), ['a']);
assert.equal(state.tag, null);
assert.deepEqual([...state.harnesses].sort(), ['mark2', 'omp', 'qwc']);
assert.equal(state.metric, 'pass');
assert.deepEqual(state.sort, { key: 'passRate', dir: -1 });

// одиночный харнесс из старой ссылки и мусор в списке
location.hash = '#h=qwc';
api.applyHash();
assert.deepEqual([...state.harnesses], ['qwc']);
location.hash = '#h=qwc,nope,omp';
api.applyHash();
assert.deepEqual([...state.harnesses].sort(), ['omp', 'qwc']);
// все харнессы выбраны — параметр h не пишется
reset();
assert.ok(!api.stateToHash().split('&').some(x => x.startsWith('h=')));

// syncUrl пишет hash и не трогает его, когда он уже актуален
reset();
location.hash = '#stale';
api.syncUrl();
assert.equal(location.hash, '');
const calls = replaceCalls;
api.syncUrl();
assert.equal(replaceCalls, calls);

console.log('url-state: все проверки прошли');