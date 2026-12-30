import { expect, it } from 'vitest';
import {
  appEntries, appPanel, type AppTrouble, grantOf, isAppPanel, portsOf, readAddress, readPorts, sameAddress, shortAddress, troubleText, urlOfPanel,
} from '../../src/model/appUrls';
import { HOST_A } from '../support/snapshots';

const app = (url: string, ports: number[] = []) => ({ name: 'Shop', url, ports });

it('names a page by its address', () => {
  const panel = appPanel('http://localhost:3000/');
  expect([isAppPanel(panel), isAppPanel('board'), urlOfPanel(panel)]).toEqual([true, false, 'http://localhost:3000/']);
  expect(shortAddress('http://localhost:3000/')).toBe('localhost:3000');
  expect(shortAddress('https://[::1]/a?b=/')).toBe('[::1]/a?b=');
});

it('knows every port of an app', () => {
  expect(portsOf(app('http://localhost:3000/a:1', [4000]))).toEqual([3000, 4000]);
  expect(portsOf(app('http://localhost/'))).toEqual([80]);
  expect(portsOf(app('https://[::1]/'))).toEqual([443]);
  expect(portsOf(app('https://[::1]:8443/'))).toEqual([8443]);
  expect(grantOf(app('http://localhost/', [1]))).not.toBe(grantOf(app('http://localhost/', [2])));
});

it('takes an address and ports as people type them', () => {
  expect(['3000', ' localhost:3000 ', 'https://localhost', '127.0.0.1:80/x', ''].map(readAddress))
    .toEqual(['http://localhost:3000/', 'http://localhost:3000', 'https://localhost', 'http://127.0.0.1:80/x', '']);
  expect(readPorts('4000, 5173 4000')).toEqual([4000, 5173]);
  expect(readPorts('')).toEqual([]);
  for (const bad of ['0', '70000', 'x', '4000;', '-1']) expect(readPorts(bad)).toBeNull();
  expect(sameAddress('http://localhost:80', 'http://LOCALHOST/')).toBe(true);
  expect(sameAddress('http://localhost:3000/', 'http://localhost:3001/')).toBe(false);
  expect(sameAddress('localhost', 'http://localhost/')).toBe(false);
  // As the host writes them, these are two.
  expect(sameAddress('http://localhost/a/./b', 'http://localhost/a/b')).toBe(false);
});

it('lists the apps in their order, without a close button, and names a host only when told', () => {
  const urls = [{ ...app('http://localhost:2/'), allowed: false }, { ...app('http://localhost:1/'), allowed: true }];
  expect(appEntries(urls, null).map(({ id, state, closable, host }) => [id, state, closable, host])).toEqual([
    ['app/http://localhost:2/', 'asks', false, null], ['app/http://localhost:1/', 'ready', false, null],
  ]);
  expect(appEntries(urls, 'studio')[0]!.host).toBe('studio');
});

it('says each trouble in a sentence, with a way on where there is one', () => {
  const say = (trouble: AppTrouble) => {
    const { text, offer } = troubleText(trouble, 'http://localhost:3000/', 'studio', 'Mac', () => 'attic');
    return [text, offer];
  };
  expect(say({ type: 'nobody_answers' })).toEqual(['Nothing is answering on localhost:3000 on studio.', 'retry']);
  expect(say({ type: 'port_taken', port: 3000, by: 'node' })).toEqual(['node on this Mac already uses port 3000, which this page needs.', 'retry']);
  expect(say({ type: 'port_taken', port: 3000, by: null })[0]).toMatch(/^Another program on this Mac/);
  expect(say({ type: 'port_of_host', port: 3000, hostId: HOST_A, stays: false })).toEqual([
    'Port 3000 on this Mac is in use for an app on attic. Only one of the two can be open at a time.', 'instead',
  ]);
  // Its page may still be there: ending it frees nothing.
  expect(say({ type: 'port_of_host', port: 3000, hostId: HOST_A, stays: true })).toEqual([
    'Port 3000 stays with the app on attic until you quit Combine.', null,
  ]);
  expect(troubleText({ type: 'certificate' }, '', '', 'computer', String).text).toMatch(/^This computer doesn't trust/);
  expect(say({ type: 'port_not_allowed', port: 80 })[0]).toContain('port 80');
  expect(say({ type: 'removed' })[1]).toBeNull();
  expect(say({ type: 'not_approved' })[1]).toBeNull();
  expect(say({ type: 'certificate' })[0]).toContain('certificate');
  expect(troubleText({ type: 'failed', text: 'too many redirects' }, '', '', 'Mac', String).detail).toBe('too many redirects');
});
