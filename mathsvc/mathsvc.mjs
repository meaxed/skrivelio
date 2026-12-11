/**
 * TechDoc math service.
 *
 * Protocol (one JSON object per line, stdin -> stdout):
 *   startup:  {"ready": true, "mathjax": "3.2.2"}
 *   request:  {"id": 7, "tex": "\\sum M_{i,A}=0", "display": false}
 *   success:  {"id": 7, "svg": "<svg ...>", "ms": 3.1}
 *   failure:  {"id": 7, "error": "..."}
 *
 * Diagnostics go to stderr; stdout carries only protocol lines.
 */
import readline from 'node:readline';
import { mathjax } from 'mathjax-full/js/mathjax.js';
import { TeX } from 'mathjax-full/js/input/tex.js';
import { SVG } from 'mathjax-full/js/output/svg.js';
import { liteAdaptor } from 'mathjax-full/js/adaptors/liteAdaptor.js';
import { RegisterHTMLHandler } from 'mathjax-full/js/handlers/html.js';
import { AllPackages } from 'mathjax-full/js/input/tex/AllPackages.js';

const adaptor = liteAdaptor();
RegisterHTMLHandler(adaptor);

const texInput = new TeX({ packages: AllPackages });
const svgOutput = new SVG({ fontCache: 'none' });
const document = mathjax.document('', { InputJax: texInput, OutputJax: svgOutput });

function send(payload) {
  process.stdout.write(JSON.stringify(payload) + '\n');
}

function convert(source, display) {
  const node = document.convert(source, { display: Boolean(display) });
  return adaptor.outerHTML(node);
}

// Warm up so the first real request is not paying all of MathJax's lazy init.
try {
  convert('x', false);
} catch (error) {
  process.stderr.write(`warmup failed: ${error}\n`);
}

process.stdout.write(JSON.stringify({ ready: true, mathjax: '3.2.2' }) + '\n');

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });

rl.on('line', (line) => {
  if (!line.trim()) return;

  let request;
  try {
    request = JSON.parse(line);
  } catch (error) {
    send({ error: `invalid JSON: ${error.message}` });
    return;
  }

  const id = request.id ?? null;
  if (typeof request.tex !== 'string') {
    send({ id, error: 'missing or non-string "tex"' });
    return;
  }

  const started = process.hrtime.bigint();
  try {
    const svg = convert(request.tex, request.display);
    const ms = Number(process.hrtime.bigint() - started) / 1e6;
    send({ id, svg, ms });
  } catch (error) {
    send({ id, error: String(error && error.message ? error.message : error) });
  }
});

rl.on('close', () => process.exit(0));

process.on('SIGTERM', () => process.exit(0));
process.on('SIGINT', () => process.exit(0));
