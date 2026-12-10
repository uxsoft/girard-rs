const registry = { json: require('./json') };
function get(name) {
  if (!registry[name]) throw new Error('unknown format ' + name);
  return registry[name];
}
module.exports = { get };
