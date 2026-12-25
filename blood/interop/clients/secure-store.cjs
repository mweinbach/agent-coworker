// The transport and the mobile transcript cache both use this Expo interface.
const values = new Map();
exports.getItemAsync = async (name) => values.get(name) ?? null;
exports.setItemAsync = async (name, value) => {
  values.set(name, value);
};
exports.deleteItemAsync = async (name) => {
  values.delete(name);
};
