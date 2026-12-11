const { get } = require('./exporters');
const [fmt, file] = process.argv.slice(2);
const rows = JSON.parse(require('fs').readFileSync(file, 'utf8'));
process.stdout.write(get(fmt)(rows));
