// SPDX-License-Identifier: MPL-2.0
type Field = { name: string; type: string; min: number; max: number; count: number; offset: number };
type Schema = { fields: Field[]; repeat: Field[]; fixedBytes: number; rowBytes: number; maxRows: number };

function checked(ok: boolean, field: string): asserts ok {
    if (!ok) throw new RangeError("Invalid Robio " + field);
}
function width(f: Field): number { return Number(f.type.slice(1)) / 8; }

function writeRow(fields: Field[], object: unknown, dst: Uint8Array, base: number, extra = 0) {
    checked(typeof object === "object" && object !== null && !Array.isArray(object)
        && Object.keys(object).length === fields.length + extra, "record");
    const row = object as Record<string, unknown>;
    for (const f of fields) {
        checked(Object.hasOwn(row, f.name), f.name);
        const values = f.count === 1 ? [row[f.name]] : row[f.name];
        checked(Array.isArray(values) && values.length === f.count, f.name);
        let at = base + f.offset;
        for (const value of values) {
            checked(Number.isInteger(value) && value >= f.min && value <= f.max, f.name);
            for (let i = 0; i < width(f); ++i) dst[at++] = value >>> (8 * i);
        }
    }
}
function readRow(fields: Field[], src: DataView, base: number): Record<string, unknown> {
    const row: Record<string, unknown> = {};
    for (const f of fields) {
        const values: number[] = [];
        for (let i = 0; i < f.count; ++i) {
            const at = base + f.offset + i * width(f);
            let v: number;
            switch (f.type) {
                case "u8": v = src.getUint8(at); break;
                case "i8": v = src.getInt8(at); break;
                case "u16": v = src.getUint16(at, true); break;
                case "i16": v = src.getInt16(at, true); break;
                case "u32": v = src.getUint32(at, true); break;
                case "i32": v = src.getInt32(at, true); break;
                default: throw new RangeError("Unknown wire type");
            }
            checked(v >= f.min && v <= f.max, f.name);
            values.push(v);
        }
        row[f.name] = f.count === 1 ? values[0] : values;
    }
    return row;
}
function encode(s: Schema, value: Record<string, unknown>): Uint8Array {
    checked(typeof value === "object" && value !== null, "record");
    const rows = s.rowBytes ? value.rows : [];
    checked((!s.rowBytes || Object.hasOwn(value, "rows")) && Array.isArray(rows) && rows.length <= s.maxRows, "rows");
    const dst = new Uint8Array(s.fixedBytes + rows.length * s.rowBytes);
    writeRow(s.fields, value, dst, 0, s.rowBytes ? 1 : 0);
    for (let i = 0; i < rows.length; ++i)
        writeRow(s.repeat, rows[i], dst, s.fixedBytes + i * s.rowBytes);
    return dst;
}
function decode(s: Schema, bytes: Uint8Array): Record<string, unknown> {
    checked(bytes instanceof Uint8Array, "payload");
    const tail = bytes.length - s.fixedBytes;
    checked(tail === 0 || (tail > 0 && s.rowBytes > 0 && tail % s.rowBytes === 0
        && tail / s.rowBytes <= s.maxRows), "length");
    const src = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const value = readRow(s.fields, src, 0);
    if (s.rowBytes) {
        const rows = [];
        for (let at = s.fixedBytes; at < bytes.length; at += s.rowBytes)
            rows.push(readRow(s.repeat, src, at));
        value.rows = rows;
    }
    return value;
}
