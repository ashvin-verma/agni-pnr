module xor_gate_tb;
    reg a, b;
    wire y;
    xor_gate uut(.a(a), .b(b), .y(y));

    initial begin
        a=0; b=0; #1; $display("%s: a=%b b=%b -> y=%b", (y===0) ? "PASS" : "FAIL", a, b, y);
        a=0; b=1; #1; $display("%s: a=%b b=%b -> y=%b", (y===1) ? "PASS" : "FAIL", a, b, y);
        a=1; b=0; #1; $display("%s: a=%b b=%b -> y=%b", (y===1) ? "PASS" : "FAIL", a, b, y);
        a=1; b=1; #1; $display("%s: a=%b b=%b -> y=%b", (y===0) ? "PASS" : "FAIL", a, b, y);
        $finish;
    end
endmodule
