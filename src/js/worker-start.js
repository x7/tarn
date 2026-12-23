class Node {}
class Element extends Node {}
class HTMLBodyElement extends Element {}
const document = { body: null };
const isNode = () => false;
const isA = (value, kind) => value instanceof kind;
