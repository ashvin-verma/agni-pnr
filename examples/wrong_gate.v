// Claims to be XOR but is actually AND — logic bug
module xor_gate(
    input a,
    input b,
    output y
);
    assign y = a & b;  // BUG: should be a ^ b
endmodule
