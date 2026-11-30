import {
  copyFile,
  mkdir,
  readFile,
  readdir,
  writeFile,
} from "node:fs/promises";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";
import GithubSlugger from "github-slugger";
import MarkdownIt from "markdown-it";

const destination = process.argv[2];
if (!destination)
  throw new Error("Pass the destination for the playground assets.");
const outdir = resolve(destination);
const web = fileURLToPath(new URL("./", import.meta.url));
const root = resolve(web, "..");

const sections = [
  [
    "Get started",
    [
      "web/README.md",
      "docs/README.md",
      "docs/introduction.md",
      "docs/getting-started",
    ],
  ],
  ["Language", ["docs/language"]],
  ["Modules and packages", ["docs/packages"]],
  ["Libraries", ["docs/libraries", "docs/reference"]],
  ["Tooling and ABI", ["docs/tooling", "docs/abi", "CHANGELOG.md"]],
];

const markdown = new MarkdownIt({ html: false });
function headingText(inline) {
  return inline.children.map(({ content }) => content).join("");
}

markdown.renderer.rules.heading_open = (
  tokens,
  index,
  options,
  { slugger },
  renderer,
) => {
  tokens[index].attrSet(
    "id",
    `doc-${slugger.slug(headingText(tokens[index + 1]))}`,
  );
  return renderer.renderToken(tokens, index, options);
};

async function listMarkdown(path) {
  if (path.endsWith(".md")) return [path];
  const names = await readdir(join(root, path));
  return names
    .filter((name) => name.endsWith(".md"))
    .map((name) => `${path}/${name}`);
}

async function buildDocumentation() {
  const catalog = await Promise.all(
    sections.map(async ([title, locations]) => {
      const paths = (await Promise.all(locations.map(listMarkdown))).flat();
      const documents = await Promise.all(
        paths.map(async (path) => {
          const source = await readFile(join(root, path), "utf8");
          const environment = { slugger: new GithubSlugger() };
          const tokens = markdown.parse(source, environment);
          const heading = tokens.findIndex(
            ({ type }) => type === "heading_open",
          );
          return {
            path,
            title: heading === -1 ? path : headingText(tokens[heading + 1]),
            html: markdown.renderer.render(
              tokens,
              markdown.options,
              environment,
            ),
          };
        }),
      );
      documents.sort((left, right) =>
        left.title.localeCompare(right.title, "en"),
      );
      return { title, documents };
    }),
  );
  await writeFile(join(outdir, "documentation.json"), JSON.stringify(catalog));
}

async function copyNotices() {
  const modules = [
    "@fontsource-variable/comfortaa",
    "@fontsource-variable/source-sans-3",
    "monaco-editor",
    "vscode-oniguruma",
    "vscode-textmate",
  ];
  for (const name of modules) {
    const source = join(web, "node_modules", name);
    const target = join(outdir, "licenses", name);
    const notices = (await readdir(source)).filter((file) =>
      /^(license|(?:thirdparty)?notices)/i.test(file),
    );
    await mkdir(target, { recursive: true });
    await Promise.all(
      notices.map((file) => copyFile(join(source, file), join(target, file))),
    );
  }
}

await mkdir(outdir, { recursive: true });
await mkdir(join(outdir, "src"), { recursive: true });
await Promise.all([
  build({
    absWorkingDir: web,
    entryPoints: {
      "src/app": "./src/app.mjs",
      "src/worker": "./src/worker.mjs",
      "src/monaco.worker": "monaco-editor/editor/editor.worker",
    },
    outdir,
    outExtension: { ".js": ".mjs" },
    assetNames: "src/assets/[name]",
    bundle: true,
    format: "esm",
    minify: true,
    legalComments: "eof",
    loader: { ".wasm": "file", ".ttf": "file", ".woff2": "file" },
  }),
  copyFile(join(web, "index.html"), join(outdir, "index.html")),
  copyFile(
    join(web, "src", "playground.css"),
    join(outdir, "src", "playground.css"),
  ),
  buildDocumentation(),
  copyNotices(),
]);
