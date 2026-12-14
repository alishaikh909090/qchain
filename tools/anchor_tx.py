#!/usr/bin/env python3
"""Build and sign a Bitcoin anchor transaction: one P2WPKH input, one OP_RETURN output with the
qchain checkpoint payload, change back to the same address. Prints the signed raw hex and txid.
It does NOT broadcast: paste the hex into your own node (`bitcoin-cli sendrawtransaction`) or a
block explorer's broadcast page yourself.

usage: anchor_tx.py <key.wif file> <utxo txid> <vout> <utxo value sats> <payload hex> [fee sats=400] [network=testnet]
Needs: pip install bitcoin-utils
"""
import sys
from bitcoinutils.setup import setup
from bitcoinutils.keys import PrivateKey
from bitcoinutils.script import Script
from bitcoinutils.transactions import Transaction, TxInput, TxOutput, TxWitnessInput

def main():
    keyf, txid, vout, value, payload = sys.argv[1:6]
    fee = int(sys.argv[6]) if len(sys.argv) > 6 else 400
    net = sys.argv[7] if len(sys.argv) > 7 else "testnet"
    setup("mainnet" if net == "mainnet" else "testnet")
    value, vout = int(value), int(vout)
    data = bytes.fromhex(payload)
    if len(data) != 48 or data[:4] != b"QCH2":
        raise SystemExit("payload must be the 48-byte QCH2 payload from `qchain checkpoint`")
    change = value - fee
    if change < 546:
        raise SystemExit(f"UTXO too small: {value} sats minus fee {fee} leaves {change} (< 546 dust limit)")
    key = PrivateKey(open(keyf).read().strip())
    pub = key.get_public_key()
    addr = pub.get_segwit_address()
    tx = Transaction(
        [TxInput(txid, vout)],
        [TxOutput(0, Script(["OP_RETURN", payload])), TxOutput(change, addr.to_script_pub_key())],
        has_segwit=True,
    )
    sig = key.sign_segwit_input(tx, 0, pub.get_address().to_script_pub_key(), value)
    tx.witnesses.append(TxWitnessInput([sig, pub.to_hex()]))
    print("address:", addr.to_string())
    print("fee sats:", fee, " vsize:", tx.get_vsize(), " change sats:", change)
    print("txid:", tx.get_txid())
    print("raw:", tx.serialize())

main()
