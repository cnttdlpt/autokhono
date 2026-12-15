const fs = require('node:fs');
const p = require('node:path');
const root = process.env.DSH_INSTALL_DIR;
const pkg = JSON.parse(fs.readFileSync(p.join(root, 'package.json'), 'utf8'));
console.log('package=' + pkg.name + '@' + pkg.version);
const docs = p.join(root, 'docs');
if (fs.existsSync(docs)) {
  console.log('docs_dir=' + docs);
  for (const name of fs.readdirSync(docs).slice(0, 200)) console.log('doc:' + name);
} else {
  console.log('docs_dir=<missing>');
}
