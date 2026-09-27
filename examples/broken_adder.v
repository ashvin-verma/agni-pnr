// Deliberately broken: cout uses OR instead of the correct carry logic
module full_adder(
    input  a,
    input  b,
    input  cin,
    output sum,
    output cout
);
    assign sum  = a ^ b ^ cin;
    assign cout = a | b;  // WRONG: should be (a & b) | (cin & (a ^ b))
endmodule
