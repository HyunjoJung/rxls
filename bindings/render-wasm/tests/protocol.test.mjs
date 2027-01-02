import test from "node:test";
import assert from "node:assert/strict";

import {
  MAX_FONT_BYTES,
  PROTOCOL,
  RenderProtocolError,
  encodeFontBundle,
  normalizeError,
  optionsJson,
  parseWorkerMessage,
  preflightRequest,
  validateSvgOutput
} from "../js/protocol.mjs";

test("protocol accepts exact requests and rejects path-like identifiers", () => {
  assert.deepEqual(
    parseWorkerMessage({
      protocol: PROTOCOL,
      type: "request",
      requestId: "request-1",
      operation: "render-page",
      payload: { pageIndex: 0 }
    }),
    {
      protocol: PROTOCOL,
      type: "request",
      requestId: "request-1",
      operation: "render-page",
      payload: { pageIndex: 0 }
    }
  );
  assert.throws(
    () =>
      parseWorkerMessage({
        protocol: PROTOCOL,
        type: "request",
        requestId: "/private/request",
        operation: "render-page",
        payload: {}
      }),
    (error) => error instanceof RenderProtocolError && error.code === "invalid_request_id"
  );
  assert.throws(
    () =>
      parseWorkerMessage({
        protocol: PROTOCOL,
        type: "request",
        requestId: "request-extra",
        operation: "capabilities",
        payload: {},
        unaccounted: new Uint8Array(32)
      }),
    (error) => error.code === "invalid_payload" && error.location === "message"
  );
  assert.throws(
    () =>
      parseWorkerMessage({
        protocol: PROTOCOL,
        type: "cancel",
        requestId: "cancel-extra",
        unaccounted: new Uint8Array(32)
      }),
    (error) => error.code === "invalid_payload" && error.location === "message"
  );
});

test("edit requests are exact, typed, and bounded before entering the worker", () => {
  const cellBytes = preflightRequest({
    operation: "set-cell",
    payload: {
      documentId: "editable",
      sheetIndex: 0,
      row: 1,
      col: 2,
      value: {
        kind: "formula",
        formula: "SUM(A1:A2)",
        cached: { kind: "number", value: 3 }
      }
    }
  });
  assert.ok(cellBytes > 0);
  assert.equal(
    preflightRequest({
      operation: "read-cell",
      payload: { documentId: "editable", sheetIndex: 0, row: 1, col: 2 }
    }),
    0
  );
  assert.throws(
    () =>
      preflightRequest({
        operation: "set-cell",
        payload: {
          documentId: "editable",
          sheetIndex: 0,
          row: 1_048_576,
          col: 0,
          value: { kind: "text", value: "outside" }
        }
      }),
    (error) => error.code === "cell_out_of_range"
  );
  assert.throws(
    () =>
      preflightRequest({
        operation: "set-cell",
        payload: {
          documentId: "editable",
          sheetIndex: 0,
          row: 0,
          col: 0,
          value: { kind: "formula", formula: "1+1", cached: { kind: "blank" } }
        }
    }),
    (error) => error.code === "invalid_edit"
  );
  assert.throws(
    () =>
      preflightRequest({
        operation: "set-cell",
        payload: {
          documentId: "editable",
          sheetIndex: 0,
          row: 0,
          col: 0,
          value: { kind: "formula", formula: "=", cached: { kind: "number", value: 0 } }
        }
      }),
    (error) => error.code === "invalid_edit"
  );
  assert.throws(
    () =>
      preflightRequest({
        operation: "set-cell",
        payload: {
          documentId: "editable",
          sheetIndex: 0,
          row: 0,
          col: 0,
          value: { kind: "formula", formula: "", cached: { kind: "number", value: 0 } }
        }
      }),
    (error) => error.code === "invalid_edit"
  );
  assert.throws(
    () =>
      preflightRequest({
        operation: "set-document-properties",
        payload: {
          documentId: "editable",
          properties: { title: "missing the other explicit fields" }
        }
      }),
    (error) => error.code === "invalid_edit"
  );
});

test("font bundle encoding is deterministic, bounded, and path-safe", () => {
  const pack = {
    manifest: new TextEncoder().encode('{"schema":"rxls.render-font-pack.v1"}'),
    members: [
      { name: "fonts/a.ttf", bytes: Uint8Array.of(1, 2, 3) },
      { name: "LICENSE.txt", bytes: Uint8Array.of(4, 5) }
    ]
  };
  const first = encodeFontBundle(pack);
  const second = encodeFontBundle(pack);
  assert.deepEqual(first, second);
  assert.equal(new TextDecoder().decode(first.subarray(0, 8)), "RXLSFPK1");
  assert.throws(
    () =>
      encodeFontBundle({
        manifest: pack.manifest,
        members: [{ name: "../host-font.ttf", bytes: Uint8Array.of(1) }]
      }),
    (error) => error.code === "unsafe_font_path"
  );
  assert.throws(
    () =>
      encodeFontBundle({
        manifest: new Uint8Array(),
        members: [
          { name: "one.bin", bytes: new Uint8Array(MAX_FONT_BYTES / 2 + 1) },
          { name: "two.bin", bytes: new Uint8Array(MAX_FONT_BYTES / 2 + 1) }
        ]
      }),
    (error) => error.code === "limit_exceeded" && error.resource === "fontMemberBytes"
  );
  assert.throws(
    () => encodeFontBundle({ ...pack, unaccounted: new Uint8Array(32) }),
    (error) => error.code === "invalid_payload" && error.location === "fontPack"
  );
  assert.throws(
    () =>
      encodeFontBundle({
        manifest: pack.manifest,
        members: [{ ...pack.members[0], unaccounted: new Uint8Array(32) }]
      }),
    (error) =>
      error.code === "invalid_payload" && error.location === "fontPack.members[0]"
  );
});

test("tile ranges reject unaccounted nested fields", () => {
  assert.throws(
    () =>
      preflightRequest({
        operation: "render-tile",
        payload: {
          documentId: "document-1",
          sheetIndex: 0,
          range: {
            firstRow: 0,
            firstCol: 0,
            lastRow: 1,
            lastCol: 1,
            unaccounted: new Uint8Array(32)
          },
          options: {}
        }
      }),
    (error) => error.code === "invalid_payload" && error.location === "payload.range"
  );
});

test("options are JSON-only and bounded by structure", () => {
  assert.equal(optionsJson({ gridlines: false }), '{"gridlines":false}');
  assert.throws(() => optionsJson({ callback() {} }), /plain prototype|object/);
  let nested = {};
  let cursor = nested;
  for (let depth = 0; depth < 18; depth += 1) {
    cursor.next = {};
    cursor = cursor.next;
  }
  assert.throws(
    () => optionsJson(nested),
    (error) => error.code === "options_too_deep"
  );
  assert.throws(
    () => optionsJson({ values: new Array(4_097).fill(0) }),
    (error) => error.code === "limit_exceeded" && error.resource === "optionArrayItems"
  );
});

test("normalized errors remove host paths and keep typed limits", () => {
  const privatePath = ["", "Users", "alice", "private", "book.xlsx"].join("/");
  const normalized = normalizeError({
    code: "limit_exceeded",
    location: "input",
    resource: "inputBytes",
    limit: 8,
    actual: 9,
    message: `failed at ${privatePath}\nnext`
  });
  assert.equal(normalized.message, "failed at [path] next");
  assert.equal(normalized.resource, "inputBytes");
  assert.equal(normalized.limit, 8);
  assert.equal(normalized.actual, 9);
  assert.doesNotMatch(JSON.stringify(normalized), /Users|book\.xlsx/);
});

test("SVG validation allows embedded pixels and passive links only", () => {
  const safe = `<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg">
    <defs><clipPath id="clip-0"><rect width="1" height="1"/></clipPath></defs>
    <a href="https://example.com/?a=1&amp;b=2"><text clip-path="url(#clip-0)">ok</text></a>
    <image href="data:image/png;base64,iVBORw0KGgo="/>
  </svg>`;
  assert.equal(validateSvgOutput(safe), new TextEncoder().encode(safe).byteLength);
  assert.doesNotThrow(() =>
    validateSvgOutput('<svg><text>visible url(https://example.com/not-a-resource)</text></svg>')
  );

  for (const svg of [
    '<svg><script>alert(1)</script></svg>',
    '<svg><foreignObject><div>x</div></foreignObject></svg>',
    '<svg><iframe src="https://evil.test"/></svg>',
    '<svg><object data="https://evil.test"/></svg>',
    '<svg><embed src="https://evil.test"/></svg>',
    '<svg><animate attributeName="x"/></svg>',
    '<svg><animateTransform attributeName="transform"/></svg>',
    '<svg><set attributeName="fill" to="red"/></svg>',
    '<svg><use href="#clip-0"/></svg>',
    '<!DOCTYPE svg><svg></svg>',
    '<?xml version="1.0"?><!DOCTYPE svg><svg></svg>',
    '<svg><!DOCTYPE svg></svg>',
    '<svg><!-- comment --></svg>',
    '<svg><![CDATA[raw]]></svg>',
    '<?xml-stylesheet type="text/xsl" href="evil.xsl"?><svg></svg>',
    '<svg><?xml-stylesheet type="text/xsl" href="evil.xsl"?></svg>',
    '<svg><image href="https://example.com/pixel.png"/></svg>',
    '<svg><image xlink:href="https://example.com/pixel.png"/></svg>',
    '<svg><a href="javascript:alert(1)"><text>x</text></a></svg>',
    '<svg><a href="data:text/html,hi"><text>x</text></a></svg>',
    '<svg><a href="java&#x73;cript:alert(1)"><text>x</text></a></svg>',
    '<svg><a href="javascript&colon;alert(1)"><text>x</text></a></svg>',
    '<svg><rect fill="url(https://example.com/pattern.svg)"/></svg>',
    '<svg><rect fill="url(#ok) url(https://example.com/pattern.svg)"/></svg>',
    '<svg><rect fill="&#117;rl(https://example.com/pattern.svg)"/></svg>',
    '<svg><rect fill="url(https://example.com/unclosed"/></svg>',
    '<svg><path d="M0 0L10 10" marker="url(https://evil.test/m.svg#m)"/></svg>',
    '<svg><rect width="10" height="10" mask-image="url(https://evil.test/m.svg#m)"/></svg>',
    '<svg><rect width="10" height="10" offset-path="url(https://evil.test/p.svg#p)"/></svg>',
    '<svg><rect width="10" height="10" fill="\\75 rl(https://evil.test/p.svg#p)"/></svg>',
    '<svg><rect width="10" height="10" clip-path="u\\72 l(https://evil.test/c.svg#c)"/></svg>',
    '<svg><rect width="10" height="10" filter="\\75 rl(https://evil.test/f.svg#f)"/></svg>',
    '<svg><rect width="10" height="10" cursor="\\75 rl(https://evil.test/c.cur), auto"/></svg>',
    '<svg><rect width="10" height="10" mask="image-set(\'https://evil.test/m.png\' 1x)"/></svg>',
    '<svg><rect width="10" height="10" mask="-webkit-image-set(\'https://evil.test/m.png\' 1x)"/></svg>',
    '<svg><rect width="10" height="10" mask="image(\'https://evil.test/m.png\')"/></svg>',
    '<svg><rect width="10" height="10" mask="cross-fade(url(#a), \'https://evil.test/m.png\')"/></svg>',
    '<svg><rect fill="url(#ok) \\75 rl(https://evil.test/x)"/></svg>',
    '<svg><a href="https://example.com" ping="https://evil.test/track"><text>x</text></a></svg>',
    '<svg><image href=data:image/png;base64,iVBORw0KGgo=/></svg>',
    '<svg><rect onclick="alert(1)"/></svg>',
    '<svg><text onload="alert(1)">hi</text></svg>',
    '<svg><g style="fill:red"/></svg>',
    '<svg><g src="https://evil.test/x"/></svg>',
    '<svg><g xml:base="https://evil.test/"/></svg>',
    '<svg><g aria-label="a>b" href="https://evil.test/x"/></svg>',
    '<svg><g aria-label="a<script>"/></svg>',
    '<svg><rect fill="red"onclick="alert(1)"/></svg>',
    '<svg><rect fill="red" fill="blue"/></svg>',
    '<svg><rect fill="red"</svg>',
    '<svg><rect fill="red/></svg>',
    '<svg><g xmlns="http://www.w3.org/1999/xhtml"/></svg>',
    '<svg></svg><script>alert(1)</script>'
  ]) {
    assert.throws(
      () => validateSvgOutput(svg),
      (error) => error.code === "unsafe_svg" || error.code === "external_svg_resource",
      `expected rejection for: ${svg}`
    );
  }
});

test("SVG validation accepts benign spreadsheet text containing attribute-like tokens", () => {
  const benignTextCases = [
    "option one=1",
    "read only=true",
    "status online=yes",
    "sale on_hold=1",
    "css style=bold",
    "image src=logo.png",
    "see href=foo",
    "a href='https://example.com'",
    "note fill='url(http://x)'",
    "marker='url(https://evil.test/m.svg)' \\75 rl(http://x) image-set('x')",
    "unicode 한글 😀 one=1 style=bold"
  ];
  for (const text of benignTextCases) {
    const attrSafe = text.replaceAll("&", "&amp;").replaceAll('"', "&quot;");
    const svg = `<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" width="100" height="20">
  <title>${attrSafe}</title>
  <defs><clipPath id="clip-0"><rect x="0" y="0" width="100" height="20"/></clipPath></defs>
  <g role="text" aria-label="${attrSafe}" data-rxls-visible-label="${attrSafe}" clip-path="url(#clip-0)"><path d="M0 0L1 1"/></g>
  <text x="2" y="14" clip-path="url(#clip-0)">${attrSafe}</text>
</svg>`;
    assert.equal(
      validateSvgOutput(svg),
      new TextEncoder().encode(svg).byteLength,
      `expected benign SVG to pass for: ${text}`
    );
  }
});
