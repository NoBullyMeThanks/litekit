#!/usr/bin/env node
/**
 * 校验母版库内的文档路径是否存在。只读、零依赖，无网络请求。
 *
 * 用法：node scripts/check-docs.mjs
 * 范围：
 *   1. 仓库内 Markdown 的本地内联链接与图片（跳过代码块、行内代码、外链和纯锚点）
 *   2. 画廊内联脚本中写死的 docs/**\/*.md 路径
 *
 * 不校验锚点、文档内容或内嵌模板与图片数量。锚点规则跨渲染器不一致，容易误报。
 */

import fs from 'node:fs';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const GALLERY = 'DESIGN模板画廊.html';
const failures = [];
let markdownFileCount = 0;
let markdownLinkCount = 0;
let galleryPathCount = 0;

function toPosix(value) {
  return value.split(path.sep).join('/');
}

function lineAt(text, offset) {
  let line = 1;
  for (let i = 0; i < offset; i += 1) {
    if (text.charCodeAt(i) === 10) line += 1;
  }
  return line;
}

function blank(text) {
  return text.replace(/[^\r\n]/g, ' ');
}

/**
 * 用空格遮蔽围栏代码块和行内代码，保留换行与原始偏移量，
 * 这样后续可以安全地用正则查找真正的 Markdown 链接。
 */
function maskCode(text) {
  let masked = '';
  let fence = null;

  for (const line of text.split(/(?<=\n)/)) {
    const bare = line.replace(/\r?\n$/, '');

    if (fence) {
      masked += blank(line);
      const close = bare.match(/^ {0,3}(`{3,}|~{3,})\s*$/);
      if (close && close[1][0] === fence.char && close[1].length >= fence.length) {
        fence = null;
      }
      continue;
    }

    const open = bare.match(/^ {0,3}(`{3,}|~{3,})(.*)$/);
    if (open && !(open[1][0] === '`' && open[2].includes('`'))) {
      fence = { char: open[1][0], length: open[1].length };
      masked += blank(line);
      continue;
    }

    masked += line;
  }

  const chars = masked.split('');
  let i = 0;
  while (i < chars.length) {
    if (chars[i] !== '`') {
      i += 1;
      continue;
    }

    let openEnd = i;
    while (chars[openEnd] === '`') openEnd += 1;
    const tickCount = openEnd - i;
    let search = openEnd;
    let closeEnd = -1;

    while (search < chars.length) {
      if (chars[search] !== '`') {
        search += 1;
        continue;
      }
      let runEnd = search;
      while (chars[runEnd] === '`') runEnd += 1;
      if (runEnd - search === tickCount) {
        closeEnd = runEnd;
        break;
      }
      search = runEnd;
    }

    if (closeEnd === -1) {
      i = openEnd;
      continue;
    }

    for (let p = i; p < closeEnd; p += 1) {
      if (chars[p] !== '\n' && chars[p] !== '\r') chars[p] = ' ';
    }
    i = closeEnd;
  }

  return chars.join('');
}

/** 逐级对照磁盘上的真实名称，避免 Windows 大小写不敏感掩盖问题。 */
function caseMismatch(absolutePath) {
  const fsRoot = path.parse(absolutePath).root;
  let current = fsRoot;

  for (const part of path.relative(fsRoot, absolutePath).split(path.sep).filter(Boolean)) {
    let entries;
    try {
      entries = fs.readdirSync(current);
    } catch {
      return null;
    }

    if (entries.includes(part)) {
      current = path.join(current, part);
      continue;
    }

    const actual = entries.find((entry) => entry.toLowerCase() === part.toLowerCase());
    if (actual) return actual;
    return null;
  }

  return null;
}

function validateTarget(absolutePath) {
  if (!fs.existsSync(absolutePath)) return '目标不存在';
  const mismatch = caseMismatch(absolutePath);
  if (mismatch) return `大小写与磁盘上的 "${mismatch}" 不一致`;
  return null;
}

function collectMarkdown(dir) {
  const files = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    if (entry.name === '.git' || entry.name === 'node_modules') continue;
    const fullPath = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      files.push(...collectMarkdown(fullPath));
    } else if (entry.isFile() && entry.name.toLowerCase().endsWith('.md')) {
      files.push(fullPath);
    }
  }
  return files;
}

function parseDestination(raw) {
  const trimmed = raw.trim();
  if (!trimmed.startsWith('<')) return trimmed.split(/\s+/)[0];
  const end = trimmed.indexOf('>');
  return end === -1 ? trimmed.slice(1) : trimmed.slice(1, end);
}

function checkMarkdown(file) {
  const content = fs.readFileSync(file, 'utf8');
  const masked = maskCode(content);
  const linkPattern = /!?\[[^\]\r\n]*\]\(([^)\r\n]+)\)/g;
  const relativeFile = toPosix(path.relative(ROOT, file));
  markdownFileCount += 1;

  for (const match of masked.matchAll(linkPattern)) {
    const destination = parseDestination(match[1]);
    if (!destination || destination.startsWith('#')) continue;
    if (/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(destination) || destination.startsWith('//')) continue;

    markdownLinkCount += 1;
    const rawTarget = destination.split('#', 1)[0].split('?', 1)[0];
    let decodedTarget;
    try {
      decodedTarget = decodeURIComponent(rawTarget);
    } catch {
      failures.push({
        file: relativeFile,
        line: lineAt(masked, match.index),
        reference: destination,
        reason: '路径包含无效的 URL 编码',
      });
      continue;
    }

    const normalized = decodedTarget.replaceAll('\\', '/');
    const absolutePath = normalized.startsWith('/')
      ? path.resolve(ROOT, `.${normalized}`)
      : path.resolve(path.dirname(file), normalized);
    const reason = validateTarget(absolutePath);
    if (reason) {
      failures.push({
        file: relativeFile,
        line: lineAt(masked, match.index),
        reference: destination,
        reason,
      });
    }
  }
}

function checkGallery() {
  const file = path.join(ROOT, GALLERY);
  if (!fs.existsSync(file)) {
    return;
  }

  const html = fs.readFileSync(file, 'utf8');
  const scriptPattern = /<script\b[^>]*>([\s\S]*?)<\/script>/gi;
  const pathPattern = /docs\/[^\s`'"<>()\\]+\.md/g;

  for (const script of html.matchAll(scriptPattern)) {
    const scriptStart = script.index + script[0].indexOf('>') + 1;
    for (const match of script[1].matchAll(pathPattern)) {
      galleryPathCount += 1;
      const absolutePath = path.resolve(ROOT, match[0]);
      const reason = validateTarget(absolutePath);
      if (reason) {
        failures.push({
          file: GALLERY,
          line: lineAt(html, scriptStart + match.index),
          reference: match[0],
          reason,
        });
      }
    }
  }
}

for (const file of collectMarkdown(ROOT)) checkMarkdown(file);
checkGallery();

if (failures.length > 0) {
  for (const failure of failures) {
    console.error(`FAIL  ${failure.file}:${failure.line}`);
    console.error(`      引用 ${failure.reference}：${failure.reason}`);
  }
  console.error(
    `\n路径校验失败：Markdown 文档 ${markdownFileCount} 份，本地链接 ${markdownLinkCount} 个，画廊文档路径 ${galleryPathCount} 个，发现 ${failures.length} 个失效引用。`,
  );
  process.exitCode = 1;
} else {
  console.log(
    `路径校验通过：Markdown 文档 ${markdownFileCount} 份，本地链接 ${markdownLinkCount} 个；画廊文档路径 ${galleryPathCount} 个。`,
  );
}
